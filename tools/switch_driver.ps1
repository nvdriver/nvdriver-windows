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

function Get-Packages([string]$originalName) {
    $enum = pnputil /enum-drivers 2>&1 | Out-String
    foreach ($blk in ($enum -split "(?m)^\s*\r?\n")) {
        if ($blk -match ('Original Name\s*:\s*' + [regex]::Escape($originalName)) -and $blk -match 'Published Name\s*:\s*(oem\d+\.inf)') {
            $oem = $Matches[1]   # taken before the next -match replaces $Matches
            $v = ''; if ($blk -match 'Driver Version\s*:\s*(.+)') { $v = $Matches[1].Trim() }
            [pscustomobject]@{ Oem = $oem; Version = $v }
        }
    }
}
function Show-Gpu {
    Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceID -like 'PCI\VEN_10DE*' -and $_.DeviceClass -eq 'DISPLAY' } |
        ForEach-Object { "GPU driver now: $($_.DeviceName)  $($_.DriverVersion)  ($($_.InfName))" }
}

if ($To -eq 'Stock') {
    $stock = @(Get-Packages 'nv_dispi.inf') + @(Get-Packages 'nv_dispig.inf') + @(Get-Packages 'nv_disp.inf')
    if (-not $stock -and -not $Force) {
        throw 'No stock NVIDIA display package is in the driver store. Install the NVIDIA driver first, or pass -Force to fall back to the Microsoft basic display driver.'
    }
    foreach ($s in $stock) { "stock package in store: $($s.Oem) $($s.Version)" }
    $mine = @(Get-Packages 'nvdriver_wddm.inf')
    if (-not $mine) { 'No nvdriver package is installed.' }
    foreach ($m in $mine) {
        "removing $($m.Oem) ($($m.Version))"
        pnputil /delete-driver $m.Oem /uninstall /force | Out-Host
    }
    pnputil /scan-devices | Out-Host
} else {
    if (-not $PackageDir -or -not (Test-Path -LiteralPath (Join-Path $PackageDir 'nvdriver_wddm.inf'))) { throw '-PackageDir must name a directory that holds nvdriver_wddm.inf.' }
    if ($Guard) { & (Join-Path $PSScriptRoot 'bootguard\bootguard.ps1') -Arm -Fallback Stock | Out-Host }
    & (Join-Path $PSScriptRoot 'install_driver.ps1') -PackageDir $PackageDir
    if ($LASTEXITCODE -ne 0) { throw "install_driver.ps1 failed with exit code $LASTEXITCODE" }
}
try { Write-VolumeCache -DriveLetter $env:SystemDrive[0] -ErrorAction SilentlyContinue } catch {}
Show-Gpu
if ($Restart) { shutdown /r /t 5 /f } else { 'Restart Windows to finish the switch.' }
