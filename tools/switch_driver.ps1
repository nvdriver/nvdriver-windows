<#
.SYNOPSIS
    One command to move the GPU between nvdriver_wddm.sys and the stock NVIDIA driver.

.DESCRIPTION
    -To Stock      removes every nvdriver package from the driver store and lets Windows bind the stock
                   NVIDIA package that is already in the store. Nothing is downloaded: if no stock package
                   is in the store the GPU ends on the Microsoft basic display driver, and the script says
                   so before doing anything unless -Force is given.
    -To Nvdriver   installs the nvdriver package in -PackageDir through install_driver.ps1. With
                   -Guard the boot guard is armed first with Stock as fallback (see bootguard\bootguard.ps1).
    A restart is needed after either direction; pass -Restart to do it at once.

.EXAMPLE
    .\switch_driver.ps1 -To Stock -Restart
    .\switch_driver.ps1 -To Nvdriver -PackageDir C:\nvdriver\pkg -Guard -Restart
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Stock', 'Nvdriver')][string]$To,
    [string]$PackageDir = '',
    [switch]$Guard,
    [switch]$Force,
    [switch]$Restart
)
$ErrorActionPreference = 'Stop'
$p = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run this from an elevated PowerShell.' }

function Get-Packages([string[]]$originalNames) {
    # Language-independent (pnputil's labels are translated on a non-English Windows).
    Get-WindowsDriver -Online | Where-Object { $originalNames -icontains (Split-Path $_.OriginalFileName -Leaf) } |
        ForEach-Object { [pscustomobject]@{ Oem = $_.Driver; Version = $_.Version } }
}
function Show-Gpu {
    Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceID -like 'PCI\VEN_10DE*' -and $_.DeviceClass -eq 'DISPLAY' } |
        ForEach-Object { "GPU driver now: $($_.DeviceName)  $($_.DriverVersion)  ($($_.InfName))" }
}

if ($To -eq 'Stock') {
    $stock = @(Get-Packages 'nv_dispi.inf', 'nv_dispig.inf', 'nv_disp.inf', 'nv_dispsi.inf', 'nv_dispwi.inf')
    if (-not $stock -and -not $Force) {
        throw 'No stock NVIDIA display package is in the driver store. Install the NVIDIA driver first, or pass -Force to fall back to the Microsoft basic display driver.'
    }
    foreach ($s in $stock) { "stock package in store: $($s.Oem) $($s.Version)" }
    $mine = @(Get-Packages 'nvdriver_wddm.inf')
    if (-not $mine) { 'No nvdriver package is installed.' }
    foreach ($m in $mine) {
        "removing $($m.Oem) ($($m.Version))"
        pnputil /delete-driver $m.Oem /uninstall /force | Out-Host
        if ($LASTEXITCODE -notin 0, 3010) { Write-Warning "pnputil exit code $LASTEXITCODE for $($m.Oem)" }
    }
    $left = @(Get-Packages 'nvdriver_wddm.inf')
    if ($left) { throw "nvdriver is still in the driver store ($(($left | ForEach-Object Oem) -join ', ')). Nothing else was changed; restart and run this again, or remove it in Safe Mode with install_driver.ps1 -Uninstall." }
    pnputil /scan-devices | Out-Host
} else {
    if (-not $PackageDir -or -not (Test-Path -LiteralPath (Join-Path $PackageDir 'nvdriver_wddm.inf'))) { throw '-PackageDir must name a directory that holds nvdriver_wddm.inf.' }
    if ($Guard) { & (Join-Path $PSScriptRoot 'bootguard\bootguard.ps1') -Arm -Fallback Stock | Out-Host }
    $want = ''
    $m = Select-String -LiteralPath (Join-Path $PackageDir 'nvdriver_wddm.inf') -Pattern '^\s*DriverVer\s*=\s*[^,]+,\s*([0-9.]+)' | Select-Object -First 1
    if ($m) { $want = $m.Matches[0].Groups[1].Value }
    # A separate process: the installer's own native commands must not decide this script's result.
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'install_driver.ps1') -PackageDir $PackageDir | Out-Host
    # install_driver.ps1 ends with "exit 0" and throws on failure, which a -File child turns into exit code 1.
    if ($LASTEXITCODE -ne 0) { throw "install_driver.ps1 failed (exit code $LASTEXITCODE). Nothing is restarted. The guard, if armed, stays armed." }
    $have = @(Get-Packages 'nvdriver_wddm.inf')
    if (-not $have -or ($want -and -not ($have | Where-Object { $_.Version -eq $want }))) {
        throw "The nvdriver package $want is not in the driver store after install_driver.ps1. The guard, if armed, stays armed; run bootguard.ps1 -Confirm only when a driver you want is installed."
    }
}
try { Write-VolumeCache -DriveLetter $env:SystemDrive[0] -ErrorAction SilentlyContinue } catch {}
Show-Gpu
if ($Restart) { shutdown /r /t 5 /f } else { 'Restart Windows to finish the switch.' }
