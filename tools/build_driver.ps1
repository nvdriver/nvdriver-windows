<#
.SYNOPSIS
    Builds, validates, packages and test-signs nvdriver_wddm.sys without Administrator privileges.

.DESCRIPTION
    Runs from a normal (non-elevated) PowerShell:
      1. tools\validate_all.ps1 (all 6 gates; -SkipChecks runs only the build and the kernel gate)
      2. tools\package_driver.ps1 -StageHostUmdData -Sign: stages the package with the local
         DriverStore UMD paths, creates the catalog and test-signs .sys and .cat. The test
         certificate is exported as nvdriver_wddm_test.cer next to them.

    A package with local host files must stay outside the repository (package_driver.ps1 refuses
    otherwise), so the default -PackageDir is nvdriver-package next to the repository folder.

    By default the test certificate lives in Cert:\CurrentUser\My ("CN=nvdriver-windows Local Test
    Signing", the same one tools\test_sign.ps1 uses), which needs no Administrator rights (it is
    created on first use). -UseMachineStore signs with the certificate in
    Cert:\LocalMachine\My instead (the store the installer has always used); that certificate must
    already exist, because creating it there needs Administrator.

    Installing the package still needs Administrator: run tools\install_driver.ps1 from an
    elevated PowerShell with the same folder, which imports nvdriver_wddm_test.cer, for example
    powershell -ExecutionPolicy Bypass -File tools\install_driver.ps1 -PackageDir ..\nvdriver-package

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File tools\build_driver.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File tools\build_driver.ps1 -SkipChecks -UseMachineStore
#>
[CmdletBinding()]
param(
    [string]$PackageDir = "",
    [switch]$SkipValidate,
    [switch]$SkipChecks,
    [switch]$SkipSign,
    [switch]$UseMachineStore
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($PackageDir)) {
    # Outside the repository: the package holds files from this machine's DriverStore.
    $PackageDir = Join-Path (Split-Path -Parent $RepoRoot) "nvdriver-package"
}
$Validate = Join-Path $RepoRoot "tools\validate_all.ps1"
$Packager = Join-Path $RepoRoot "tools\package_driver.ps1"

if (-not $SkipValidate) {
    Write-Host "==> Validating and building (tools\validate_all.ps1)..." -ForegroundColor Cyan
    & $Validate -SkipChecks:$SkipChecks
    if ($LASTEXITCODE -ne 0) { throw "validate_all.ps1 failed ($LASTEXITCODE)" }
}

$CertStore = if ($UseMachineStore) { "LocalMachine" } else { "CurrentUser" }
$PackageArgs = @{
    OutDir           = $PackageDir
    StageHostUmdData = $true
    CertStore        = $CertStore
}
if (-not $SkipSign) { $PackageArgs.Sign = $true }

$What = if ($SkipSign) { "unsigned" } else { "signed with the $CertStore test certificate" }
Write-Host "==> Packaging ($What)..." -ForegroundColor Cyan
& $Packager @PackageArgs

Write-Host "==> Done: $PackageDir. Install it from an elevated PowerShell with: tools\install_driver.ps1 -PackageDir `"$PackageDir`"" -ForegroundColor Green
