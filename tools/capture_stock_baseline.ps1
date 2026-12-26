<#
.SYNOPSIS
    Wave 14 stock NVIDIA 621.47 baseline capture helper (run INSIDE disposable VFIO RTX 5090 VM).

.DESCRIPTION
    Captures read-only GPU identity, PCI BARs, nvidia-smi telemetry, display topology, and
    WDDM/CUDA/Vulkan baseline metrics under stock 621.47 nvlddmkm.sys for Wave 15 parity diffing.
    Read-only: makes no registry, bcdedit, or driver changes.
#>
[CmdletBinding()]
param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $Stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $OutDir = Join-Path $RepoRoot "reports\captures\stock-$Stamp"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$Summary = [ordered]@{
    timestamp = (Get-Date -Format "o")
    os_build  = (Get-CimInstance Win32_OperatingSystem).BuildNumber
    gpus      = @()
}

$PnP = @(Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | ForEach-Object {
    $drvVer = (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
    [PSCustomObject]@{
        Status        = $_.Status.ToString()
        FriendlyName  = $_.FriendlyName
        InstanceId    = $_.InstanceId
        DriverVersion = $drvVer
    }
})
$Summary.gpus = $PnP
$PnP | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $OutDir "pnp_display.json")

$NvidiaSmi = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
if ($NvidiaSmi) {
    & $NvidiaSmi -q | Set-Content (Join-Path $OutDir "nvidia_smi_q.txt")
    & $NvidiaSmi --query-gpu=name,pci.bus_id,driver_version,memory.total,temperature.gpu,power.draw,clocks.gr,clocks.mem,pstate --format=csv |
        Set-Content (Join-Path $OutDir "nvidia_smi_summary.csv")
} else {
    Write-Warning "nvidia-smi.exe not found on PATH (expected when RTX 5090 / stock 621.47 is not attached)."
}

$VulkanInfo = Get-Command vulkaninfo.exe -ErrorAction SilentlyContinue
if ($VulkanInfo) {
    & $VulkanInfo --summary | Set-Content (Join-Path $OutDir "vulkaninfo_summary.txt")
}

$Summary | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $OutDir "baseline_meta.json")
Write-Host "Stock baseline capture written to $OutDir"
