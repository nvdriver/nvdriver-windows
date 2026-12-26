<#
.SYNOPSIS
    One-click clean-room installer / uninstaller for nvdriver-windows (nvdriver_wddm.sys).

.DESCRIPTION
    Supports both prebuilt GitHub Release packages (no WDK required) and building from source:
      - Prebuilt release zip:  .\install_driver.ps1
      - Build from source:     .\tools\install_driver.ps1 -BuildFromSource
      - Safe rollback:         .\install_driver.ps1 -Uninstall

    Clean-room note: nvdriver-windows ships ONLY the pure-Rust kernel-mode miniport driver
    (nvdriver_wddm.sys). When stock NVIDIA user-mode libraries (Direct3D/Vulkan/OpenGL/CUDA)
    are already present in your Windows DriverStore, this installer automatically wires the
    display adapter registry paths to your local DriverStore UMDs without redistributing any
    proprietary files.
#>
[CmdletBinding()]
param(
    [switch]$Uninstall,
    [switch]$BuildFromSource,
    [switch]$EnableTestSigning,
    [switch]$SkipTestSigningCheck,
    # Accept that no GPU listed in the INF is present (for example an eGPU enclosure that is
    # switched off): the package is staged, Windows binds it when the GPU is connected, and the
    # script ends with a warning instead of an error. A GPU that is present but does not bind or
    # start is still an error.
    [switch]$AllowAbsentGpu,
    [string]$PackageDir = ""
)

$ErrorActionPreference = "Stop"

function Test-IsAdmin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($id)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-IsAdmin)) {
    throw "Administrator privileges are required. Right-click PowerShell -> 'Run as Administrator' and re-run this script."
}

function Flush-SystemDrive {
    try {
        Write-VolumeCache -DriveLetter C -ErrorAction SilentlyContinue
    } catch {
        # Best-effort cache flush
    }
}

function Uninstall-NvDriverWindows {
    Write-Host "==> Scanning DriverStore for nvdriver_wddm.inf packages..." -ForegroundColor Cyan
    $enumOut = pnputil /enum-drivers 2>&1 | Out-String
    $blocks = $enumOut -split "(?m)^\s*\r?\n"
    $removed = 0
    foreach ($blk in $blocks) {
        if ($blk -match "Original Name\s*:\s*nvdriver_wddm\.inf" -and $blk -match "Published Name\s*:\s*(oem\d+\.inf)") {
            $oem = $Matches[1]
            Write-Host "    Removing $oem (nvdriver_wddm.inf)..." -ForegroundColor Yellow
            pnputil /delete-driver $oem /uninstall /force | Out-Host
            $removed++
        }
    }
    if ($removed -eq 0) {
        Write-Host "No installed nvdriver_wddm.inf packages found." -ForegroundColor Yellow
    } else {
        Write-Host "Removed $removed nvdriver_wddm.inf package(s). Rescanning PnP devices..." -ForegroundColor Green
        pnputil /scan-devices | Out-Host
        Flush-SystemDrive
    }
    Write-Host "==> Current display adapters:" -ForegroundColor Cyan
    Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, Status | Format-Table -AutoSize
}

if ($Uninstall) {
    Uninstall-NvDriverWindows
    exit 0
}

# Resolve package directory (supports running from unzipped release dir OR from repo tools/)
if ([string]::IsNullOrWhiteSpace($PackageDir)) {
    if ($BuildFromSource) {
        $PackageDir = Join-Path ([IO.Path]::GetTempPath()) ("nvdriver-local-" + [Guid]::NewGuid().ToString('N'))
    } elseif (Test-Path (Join-Path $PSScriptRoot "nvdriver_wddm.inf")) {
        $PackageDir = $PSScriptRoot
    } else {
        $RepoRoot = Split-Path -Parent $PSScriptRoot
        $PackageDir = Join-Path $RepoRoot "target\package"
    }
}

if ($BuildFromSource) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
    $Validate = Join-Path $RepoRoot "tools\validate_all.ps1"
    $Packager = Join-Path $RepoRoot "tools\package_driver.ps1"
    if (-not (Test-Path $Validate) -or -not (Test-Path $Packager)) {
        throw "-BuildFromSource must be run from a cloned nvdriver-windows repository."
    }
    Write-Host "==> Running full Rust build & 6/6 kernel hygiene validation..." -ForegroundColor Cyan
    & $Validate
    if ($LASTEXITCODE -ne 0) { throw "validate_all.ps1 failed ($LASTEXITCODE)" }

    $CertSubject = "CN=nvdriver-windows Test Signing"
    $Cert = Get-ChildItem Cert:\LocalMachine\My -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -eq $CertSubject } | Select-Object -First 1
    if (-not $Cert) {
        Write-Host "==> Creating self-signed test certificate ($CertSubject)..." -ForegroundColor Cyan
        $Cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $CertSubject `
            -CertStoreLocation Cert:\LocalMachine\My -KeyExportPolicy Exportable
    }

    $SignTool = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match "x64" } | Select-Object -First 1 -ExpandProperty FullName
    if (-not $SignTool) { throw "WDK signtool.exe not found under Windows Kits 10." }

    $SysPath = Join-Path $RepoRoot "target\wddm\nvdriver_wddm.sys"
    Write-Host "==> Signing $SysPath..." -ForegroundColor Cyan
    & $SignTool sign /v /fd SHA256 /sm /s My /sha1 $Cert.Thumbprint $SysPath
    if ($LASTEXITCODE -ne 0) { throw "signtool failed on nvdriver_wddm.sys" }

    Write-Host "==> Packaging driver with local DriverStore UMD paths..." -ForegroundColor Cyan
    & $Packager -OutDir $PackageDir -StageHostUmdData
    if ($LASTEXITCODE -ne 0) { throw "package_driver.ps1 failed" }

    $CatPath = Join-Path $PackageDir "nvdriver_wddm.cat"
    if (Test-Path $CatPath) {
        & $SignTool sign /v /fd SHA256 /sm /s My /sha1 $Cert.Thumbprint $CatPath
        if ($LASTEXITCODE -ne 0) { throw "signtool failed on nvdriver_wddm.cat" }
    }
    Export-Certificate -Cert $Cert -FilePath (Join-Path $PackageDir "nvdriver_wddm_test.cer") -Force | Out-Null
}

$PackageDir = $PackageDir.Trim('"')
if ($PackageDir.Length -gt 3 -or ($PackageDir.Length -gt 1 -and -not $PackageDir.EndsWith(':\'))) {
    $PackageDir = $PackageDir.TrimEnd('\')
}
$InfPath = Join-Path $PackageDir "nvdriver_wddm.inf"
$SysFile = Join-Path $PackageDir "nvdriver_wddm.sys"
$CerPath = Join-Path $PackageDir "nvdriver_wddm_test.cer"

if (-not (Test-Path $InfPath) -or -not (Test-Path $SysFile)) {
    throw "Driver package files not found in $PackageDir (expected nvdriver_wddm.inf and nvdriver_wddm.sys). Download a release zip or pass -BuildFromSource."
}

# Check Windows Test-Signing status
if (-not $SkipTestSigningCheck) {
    $bcd = bcdedit /enum "{current}" 2>&1 | Out-String
    $testSigningOn = ($bcd -match "(?i)testsigning\s+Yes")
    if (-not $testSigningOn) {
        if ($EnableTestSigning) {
            Write-Host "==> Enabling Windows Test-Signing mode (bcdedit /set testsigning on)..." -ForegroundColor Yellow
            bcdedit /set testsigning on | Out-Host
            if ($LASTEXITCODE -ne 0) {
                throw "Failed to enable test-signing (is Secure Boot enabled in BIOS/UEFI? Disable Secure Boot first)."
            }
            Write-Host "Test-Signing enabled. Please REBOOT Windows, then re-run .\install_driver.ps1." -ForegroundColor Green
            exit 0
        } else {
            Write-Warning "Windows Test-Signing mode is currently OFF."
            Write-Host "Because nvdriver-windows is test-signed (pre-WHQL alpha), run:" -ForegroundColor Yellow
            Write-Host "    bcdedit /set testsigning on" -ForegroundColor White
            Write-Host "  (or re-run this script with -EnableTestSigning), then REBOOT and re-run .\install_driver.ps1." -ForegroundColor Yellow
            exit 1
        }
    }
}

# Trust test-signing certificate
if (Test-Path $CerPath) {
    Write-Host "==> Importing test-signing certificate into LocalMachine Root & TrustedPublisher..." -ForegroundColor Cyan
    foreach ($store in @("Root", "TrustedPublisher")) {
        try {
            Import-Certificate -FilePath $CerPath -CertStoreLocation "Cert:\LocalMachine\$store" -ErrorAction Stop | Out-Null
        } catch {
            & certutil -f -addstore $store $CerPath | Out-Null
            if ($LASTEXITCODE -ne 0) { throw }
        }
    }
} else {
    Write-Warning "nvdriver_wddm_test.cer not found in $PackageDir; assuming signing certificate is already trusted."
}

$UmdRegistry = Join-Path $PSScriptRoot 'umd_registry.ps1'
if (-not (Test-Path -LiteralPath $UmdRegistry)) {
    throw "Missing $UmdRegistry (ships next to install_driver.ps1). Nothing was installed."
}
. $UmdRegistry

# Install driver via pnputil
Write-Host "==> Installing $InfPath via pnputil..." -ForegroundColor Cyan
pnputil /add-driver $InfPath /install | Out-Host
$pnpExit = $LASTEXITCODE
if ($pnpExit -ne 0 -and $pnpExit -ne 3010) {
    throw "pnputil /add-driver failed with exit code $pnpExit"
}

# Verify that at least one physically present display adapter actually bound to
# nvdriver_wddm and started cleanly (or is pending reboot) BEFORE wiring UMD
# registry values. Brief bounded retries absorb transient post-pnputil PnP
# start states so bootguard rollbacks and hot-switches do not false-fail.
$probeBoundDevices = {
    $found = @()
    if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
        $presentDisplay = @(Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue)
        foreach ($dev in $presentDisplay) {
            $svc = (Get-PnpDeviceProperty -InstanceId $dev.InstanceId -KeyName 'DEVPKEY_Device_Service' -ErrorAction SilentlyContinue).Data
            if ($svc -ieq 'nvdriver_wddm') {
                $problem = (Get-PnpDeviceProperty -InstanceId $dev.InstanceId -KeyName 'DEVPKEY_Device_ProblemCode' -ErrorAction SilentlyContinue).Data
                if ($null -eq $problem) { $problem = 0 }
                $found += [pscustomobject]@{
                    Name        = $dev.FriendlyName
                    InstanceId  = $dev.InstanceId
                    Status      = $dev.Status
                    ProblemCode = [int]$problem
                }
            }
        }
    } else {
        $presentDisplay = @(Get-CimInstance -ClassName Win32_PnPEntity -Filter "PNPClass='Display' AND Present=TRUE" -ErrorAction SilentlyContinue)
        foreach ($dev in $presentDisplay) {
            if ($dev.Service -ieq 'nvdriver_wddm') {
                $found += [pscustomobject]@{
                    Name        = $dev.Name
                    InstanceId  = $dev.PNPDeviceID
                    Status      = $dev.Status
                    ProblemCode = [int]$dev.ConfigManagerErrorCode
                }
            }
        }
    }
    return $found
}

# -AllowAbsentGpu: when no device the INF binds is present at all, there is nothing to wait for.
$absentGpu = $false
if ($AllowAbsentGpu) {
    $presentIds = if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
        @(Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue | ForEach-Object InstanceId)
    } else {
        @(Get-CimInstance -ClassName Win32_PnPEntity -Filter "Present=TRUE" -ErrorAction SilentlyContinue | ForEach-Object PNPDeviceID)
    }
    $infIds = Get-NvInfDeviceIds -InfText (Get-Content -Raw -LiteralPath $InfPath)
    $absentGpu = (@(Find-NvPresentInfDevices -PresentInstanceIds $presentIds -InfDeviceIds $infIds)).Count -eq 0
}

if ($absentGpu) {
    $installState = [pscustomobject]@{ Outcome = 'Absent'; BoundDevices = @(); StartedDevices = @(); RebootDevices = @(); FailedDevices = @() }
    Write-Warning "No GPU listed in nvdriver_wddm.inf is present (-AllowAbsentGpu). The package is staged in the DriverStore; Windows binds it when the GPU is connected. If it does not start then, run this script again with the GPU connected."
} else {
    $installState = Wait-NvDriverBindState -Probe $probeBoundDevices -PnpExit $pnpExit -MaxAttempts 5 -DelaySeconds 1
}
if ($installState.Outcome -eq 'NoBoundDevice' -or $installState.Outcome -eq 'Failed') {
    Write-Host ""
    Write-Host "==> Diagnostics: Win32_VideoController" -ForegroundColor Yellow
    Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, Status, PNPDeviceID | Format-Table -AutoSize
    if ($installState.Outcome -eq 'NoBoundDevice') {
        throw "Driver package was staged in the DriverStore, but no present GPU bound to service 'nvdriver_wddm'. Check that your GPU PCI ID is listed in nvdriver_wddm.inf and supported by this build."
    }
    $detail = ($installState.FailedDevices | ForEach-Object { "$($_.Name) [$($_.InstanceId)] Status=$($_.Status) ProblemCode=$($_.ProblemCode)" }) -join "; "
    throw "nvdriver_wddm bound to present GPU(s) but did not start cleanly: $detail"
}

# Wire the local DriverStore UMD paths (Direct3D / Vulkan / OpenGL / OpenCL, 64- and 32-bit)
# when stock NVIDIA user-mode libraries exist. Runs only after a present GPU bound and
# either started cleanly or is pending reboot, so a failed install leaves class-key UMD
# registry values untouched. A machine-local package already names its matching UMD branch
# in the INF: reuse that directory rather than another version from the DriverStore, so
# every path comes from one package and stale paths left on the reused class key by an
# earlier package are cleared.
$hostUmdDir = $null
if (Test-Path (Join-Path $PackageDir 'nvcubins.bin')) {
    $staged = [regex]::Match((Get-Content -Raw -LiteralPath $InfPath),
        '(?im)^HKR,,\s*UserModeDriverName\s*,[^,]+,\s*"([^"]+)\\nvldumdx\.dll"')
    if ($staged.Success) { $hostUmdDir = $staged.Groups[1].Value }
} else {
    $hostUmdDir = Get-ChildItem "C:\Windows\System32\DriverStore\FileRepository\nv*.inf_*\nvldumdx.dll" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1 | ForEach-Object { Split-Path -Parent $_.FullName }
}
if ($hostUmdDir) {
    $classRoot = "HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"
    $subkeys = Get-ChildItem $classRoot -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -match "^\d{4}$" }
    foreach ($sk in $subkeys) {
        $props = Get-ItemProperty $sk.PSPath -ErrorAction SilentlyContinue
        if ($props.InfPath -and ($props.DriverDesc -match "nvdriver" -or $props.ProviderName -match "nvdriver")) {
            Write-Host "==> Wiring local DriverStore UMD paths on $($sk.PSChildName) from $hostUmdDir..." -ForegroundColor Cyan
            # Direct3D, Vulkan, OpenGL and OpenCL for 64- and 32-bit clients, all from the
            # same package; stale paths left on the key by an earlier package are removed.
            $wired = Set-NvUmdRegistryValues -KeyPath $sk.PSPath -UmdDir $hostUmdDir
            Write-Host ("    " + (($wired | ForEach-Object Name) -join ", "))
        }
    }
}

Flush-SystemDrive

Write-Host ""
Write-Host "==> Verification: Win32_VideoController" -ForegroundColor Green
Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, Status, PNPDeviceID | Format-Table -AutoSize

$nvSmi = Get-Command nvidia-smi -ErrorAction SilentlyContinue
if ($nvSmi -and $installState.Outcome -eq 'Started') {
    Write-Host "==> Verification: nvidia-smi" -ForegroundColor Green
    & $nvSmi.Source
}
if ($installState.Outcome -eq 'Absent') {
    Write-Host "Installation staged; no listed GPU is present (pnputil exit $pnpExit). Windows binds nvdriver_wddm when the GPU is connected. To roll back cleanly at any time, run: .\install_driver.ps1 -Uninstall" -ForegroundColor Yellow
} elseif ($installState.Outcome -eq 'Started') {
    Write-Host "Installation complete ($($installState.StartedDevices.Count) GPU(s) started). To roll back cleanly at any time, run: .\install_driver.ps1 -Uninstall" -ForegroundColor Green
} else {
    Write-Host "Installation staged and bound ($($installState.BoundDevices.Count) GPU(s) pending reboot; pnputil exit $pnpExit). Reboot Windows to start nvdriver_wddm. To roll back cleanly at any time, run: .\install_driver.ps1 -Uninstall" -ForegroundColor Yellow
}

# An explicit result: without it a caller sees the exit code of whichever native command ran last
# (the optional nvidia-smi check above, or pnputil's 3010), not whether the installation succeeded.
exit 0
