<#
.SYNOPSIS
    User-mode driver (UMD) registry contract shared by package_driver.ps1 and install_driver.ps1.

.DESCRIPTION
    nvdriver_wddm.sys delegates Direct3D, Vulkan, OpenGL and OpenCL to the NVIDIA user-mode
    libraries already present in the machine's own DriverStore (nothing is redistributed).
    Windows and the Khronos loaders find those libraries through values on the display
    adapter's class key ("software key"):

        D3D9-12   UserModeDriverName / UserModeDriverNameWoW / InstalledDisplayDrivers
        D3D12     UserModeDriverCompiler(+Wow), UserModeDListDriverName(+Wow)
        Vulkan    VulkanDriverName(+WoW), VulkanImplicitLayers(+Wow), VulkanSC*
        OpenGL    OpenGLDriverName(+WoW), OpenGLFlags(+WoW), OpenGLVersion(+WoW)
        OpenCL    OpenCLDriverName(+Wow)

    The names, value kinds and element counts below are the ones observed [O] on the class key
    written by the stock 621.47 (32.0.16.2147) nv_dispi.inf on an RTX 5090.

    Every value that names a DriverStore file is emitted only when that file exists in
    -UmdDir, and all of them come from the same directory. Registering only the 64-bit D3D
    values leaves Vulkan, OpenCL and 32-bit applications without a driver, or worse, pointing
    at whatever an earlier NVIDIA package left on the reused class key: Windows deletes that
    package's directory later and the Vulkan loader then reports "Found no drivers".
#>

function Get-NvUmdRegistryValues {
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][string]$UmdDir)

    $UmdDir = $UmdDir.TrimEnd('\')
    $p = { param($leaf) Join-Path $UmdDir $leaf }
    $has = { param($leaf) Test-Path -LiteralPath (Join-Path $UmdDir $leaf) -PathType Leaf }
    $rows = New-Object System.Collections.Generic.List[object]
    $add = {
        param([string]$Name, [string]$Kind, $Value)
        $rows.Add([pscustomobject]@{ Name = $Name; Kind = $Kind; Value = $Value })
    }
    # A file-backed value: $Count copies of the full path, or nothing when the file is absent.
    $file = {
        param([string]$Name, [string]$Kind, [string]$Leaf, [int]$Count = 1)
        if (& $has $Leaf) {
            $full = & $p $Leaf
            if ($Kind -eq 'MultiString') { & $add $Name $Kind (@($full) * $Count) }
            else { & $add $Name $Kind $full }
            return $true
        }
        return $false
    }

    # Direct3D. InstalledDisplayDrivers holds one comma-joined entry per bitness.
    $installed = @()
    if (& $file 'UserModeDriverName' 'MultiString' 'nvldumdx.dll' 4) {
        $installed += ((@(& $p 'nvldumdx.dll') * 4) -join ',')
    }
    if (& $file 'UserModeDriverNameWoW' 'MultiString' 'nvldumd.dll' 4) {
        $installed += ((@(& $p 'nvldumd.dll') * 4) -join ',')
    }
    if ($installed.Count) { & $add 'InstalledDisplayDrivers' 'MultiString' $installed }
    [void](& $file 'UserModeDriverCompiler' 'String' 'nvd3d12scx.dll')
    [void](& $file 'UserModeDriverCompilerWow' 'String' 'nvd3d12sc.dll')
    [void](& $file 'UserModeDListDriverName' 'MultiString' 'nvdlistx.dll')
    [void](& $file 'UserModeDListDriverNameWow' 'MultiString' 'nvdlist.dll')

    # Vulkan (the loader reads the ICD manifest path, and the same manifest as implicit layer).
    [void](& $file 'VulkanDriverName' 'String' 'nv-vk64.json')
    [void](& $file 'VulkanImplicitLayers' 'String' 'nv-vk64.json')
    [void](& $file 'VulkanDriverNameWoW' 'String' 'nv-vk32.json')
    [void](& $file 'VulkanImplicitLayersWow' 'String' 'nv-vk32.json')
    [void](& $file 'VulkanSCDriverName' 'String' 'nv-vksc64.json')
    [void](& $file 'VulkanSCImplicitLayers' 'String' 'nv-vksc64.json')

    # OpenGL.
    if (& $file 'OpenGLDriverName' 'MultiString' 'nvoglv64.dll') {
        & $add 'OpenGLFlags' 'DWord' 3
        & $add 'OpenGLVersion' 'DWord' 0x1000
    }
    if (& $file 'OpenGLDriverNameWoW' 'MultiString' 'nvoglv32.dll') {
        & $add 'OpenGLFlagsWoW' 'DWord' 3
        & $add 'OpenGLVersionWoW' 'DWord' 0x1000
    }

    # OpenCL.
    [void](& $file 'OpenCLDriverName' 'String' 'nvopencl64.dll')
    [void](& $file 'OpenCLDriverNameWow' 'String' 'nvopencl32.dll')

    return $rows.ToArray()
}

# Every value name this contract owns, including the ones Get-NvUmdRegistryValues leaves out
# when a file is missing. Used to clear values inherited from an earlier driver package.
function Get-NvUmdRegistryNames {
    @('UserModeDriverName', 'UserModeDriverNameWoW', 'InstalledDisplayDrivers',
      'UserModeDriverCompiler', 'UserModeDriverCompilerWow',
      'UserModeDListDriverName', 'UserModeDListDriverNameWow', 'UserModeDriverNameWsl',
      'VulkanDriverName', 'VulkanImplicitLayers', 'VulkanDriverNameWoW', 'VulkanImplicitLayersWow',
      'VulkanSCDriverName', 'VulkanSCImplicitLayers',
      'OpenGLDriverName', 'OpenGLFlags', 'OpenGLVersion',
      'OpenGLDriverNameWoW', 'OpenGLFlagsWoW', 'OpenGLVersionWoW',
      'OpenCLDriverName', 'OpenCLDriverNameWow',
      'DriverSupportModules', 'DriverSupportModulesWow')
}

# INF AddReg lines ("HKR,, Name, flags, value[,value...]") for a machine-local package.
function ConvertTo-NvUmdInfAddReg {
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][object[]]$Values)

    foreach ($v in $Values) {
        switch ($v.Kind) {
            'MultiString' {
                $quoted = ($v.Value | ForEach-Object { '"' + $_ + '"' }) -join ','
                'HKR,, {0}, 0x00010002, {1}' -f $v.Name, $quoted
            }
            'String' { 'HKR,, {0}, 0x00000000, "{1}"' -f $v.Name, $v.Value }
            'DWord' { 'HKR,, {0}, 0x00010001, 0x{1:X8}' -f $v.Name, [int]$v.Value }
            default { throw "Unsupported registry kind $($v.Kind) for $($v.Name)" }
        }
    }
}

# Write the contract to an adapter class key. Values the contract owns but cannot back with a
# file in -UmdDir are removed when they still point into a DriverStore directory, so a stale
# path from an earlier package never survives.
function Set-NvUmdRegistryValues {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][string]$KeyPath,
        [Parameter(Mandatory = $true)][string]$UmdDir
    )

    $values = @(Get-NvUmdRegistryValues -UmdDir $UmdDir)
    $written = @{}
    foreach ($v in $values) {
        Set-ItemProperty -Path $KeyPath -Name $v.Name -Type $v.Kind -Value $v.Value
        $written[$v.Name] = $true
    }
    $prefix = (Join-Path $UmdDir '').ToLowerInvariant()
    $key = Get-Item -Path $KeyPath
    foreach ($name in Get-NvUmdRegistryNames) {
        if ($written.ContainsKey($name) -or ($key.GetValueNames() -notcontains $name)) { continue }
        $foreign = @($key.GetValue($name)) | Where-Object {
            "$_" -match '\\DriverStore\\FileRepository\\' -and
            !("$_".ToLowerInvariant().Contains($prefix))
        }
        if ($foreign) { Remove-ItemProperty -Path $KeyPath -Name $name }
    }
    return $values
}

# Pure decision helper for install_driver.ps1: classifies present display adapters bound to
# service 'nvdriver_wddm' into Started, RebootRequired, NoBoundDevice, or Failed.
# Code 14 (CM_PROB_NEED_RESTART) is treated as RebootRequired regardless of whether pnputil
# returned 0 or 3010 so hot-switches and bootguard rollbacks do not false-fail.
function Test-NvDriverInstallState {
    [CmdletBinding()]
    param(
        [AllowEmptyCollection()][AllowNull()][object[]]$BoundDevices = @(),
        [int]$PnpExit = 0
    )

    $bound = @($BoundDevices | Where-Object { $null -ne $_ })
    if ($bound.Count -eq 0) {
        return [pscustomobject]@{
            Outcome        = 'NoBoundDevice'
            BoundDevices   = @()
            StartedDevices = @()
            RebootDevices  = @()
            FailedDevices  = @()
        }
    }

    $started = @($bound | Where-Object { $_.Status -ieq 'OK' -and [int]$_.ProblemCode -eq 0 })
    $reboot = @($bound | Where-Object { [int]$_.ProblemCode -eq 14 }) # CM_PROB_NEED_RESTART
    $failed = @($bound | Where-Object {
        -not ($_.Status -ieq 'OK' -and [int]$_.ProblemCode -eq 0) -and
        ([int]$_.ProblemCode -ne 14)
    })

    $outcome = if ($failed.Count -gt 0) {
        'Failed'
    } elseif ($reboot.Count -gt 0 -or $PnpExit -eq 3010) {
        'RebootRequired'
    } else {
        'Started'
    }

    return [pscustomobject]@{
        Outcome        = $outcome
        BoundDevices   = $bound
        StartedDevices = $started
        RebootDevices  = $reboot
        FailedDevices  = $failed
    }
}

# NVIDIA device ids (`VEN_10DE&DEV_xxxx`, upper case, once each) that an INF binds.
function Get-NvInfDeviceIds {
    [CmdletBinding()]
    param([AllowEmptyString()][string]$InfText = '')

    $ids = foreach ($m in [regex]::Matches($InfText, '(?i)PCI\\VEN_10DE&DEV_([0-9A-F]{4})')) {
        'VEN_10DE&DEV_' + $m.Groups[1].Value.ToUpperInvariant()
    }
    return @($ids | Select-Object -Unique)
}

# The present device instance ids that belong to a device id the INF binds. Used by
# install_driver.ps1 -AllowAbsentGpu to tell "no such GPU is connected" (an eGPU enclosure
# that is switched off) from "a GPU is connected but did not bind or start".
function Find-NvPresentInfDevices {
    [CmdletBinding()]
    param(
        [AllowEmptyCollection()][AllowNull()][string[]]$PresentInstanceIds = @(),
        [AllowEmptyCollection()][AllowNull()][string[]]$InfDeviceIds = @()
    )

    $wanted = @($InfDeviceIds | Where-Object { $_ } | ForEach-Object { $_.ToUpperInvariant() })
    if ($wanted.Count -eq 0) { throw 'Cannot determine GPU presence: no NVIDIA device IDs in the INF.' }
    if (-not $PresentInstanceIds) { throw 'Cannot determine GPU presence: device enumeration returned no IDs.' }
    $found = foreach ($id in $PresentInstanceIds) {
        if ([string]::IsNullOrWhiteSpace($id)) { throw 'Cannot determine GPU presence: missing device instance ID.' }
        $m = [regex]::Match($id, '(?i)^PCI\\(VEN_10DE&DEV_[0-9A-F]{4})')
        if ($m.Success -and $wanted -contains $m.Groups[1].Value.ToUpperInvariant()) { $id }
    }
    return @($found)
}

# Enumerates present PnP device instance IDs, failing closed on any provider error.
# A provider can return part of the inventory before it reports an error.
function Get-NvPresentDeviceIds {
    [CmdletBinding()]
    param()

    if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
        return @(Get-PnpDevice -PresentOnly -ErrorAction Stop | ForEach-Object { $_.InstanceId })
    }
    return @(Get-CimInstance -ClassName Win32_PnPEntity -Filter 'Present=TRUE' -ErrorAction Stop | ForEach-Object { $_.PNPDeviceID })
}

# Pure preflight decision helper for install_driver.ps1 (Issue #704): decides BEFORE touching
# certificates or calling pnputil whether to Install (matching GPU present), StageOnly
# (-AllowAbsentGpu with no matching GPU present -> pnputil /add-driver without /install), or
# RefuseNoMatchingGpu (no matching GPU present -> fail cleanly without staging or restarting).
function Test-NvInstallPreflight {
    [CmdletBinding()]
    param(
        [AllowEmptyCollection()][AllowNull()][string[]]$PresentInstanceIds = @(),
        [AllowEmptyString()][string]$InfText = '',
        [switch]$AllowAbsentGpu
    )

    $infIds = @(Get-NvInfDeviceIds -InfText $InfText)
    $matched = @(Find-NvPresentInfDevices -PresentInstanceIds $PresentInstanceIds -InfDeviceIds $infIds)
    $presentNvidiaList = foreach ($id in $PresentInstanceIds) {
        $m = [regex]::Match($id, '(?i)^PCI\\(VEN_10DE&DEV_[0-9A-F]{4})')
        if ($m.Success) { $m.Groups[1].Value.ToUpperInvariant() }
    }
    $presentNvidia = @($presentNvidiaList | Select-Object -Unique)
    $unmatchedNvidia = @($presentNvidia | Where-Object { $infIds -notcontains $_ })

    $action = if ($matched.Count -gt 0) {
        'Install'
    } elseif ($AllowAbsentGpu) {
        'StageOnly'
    } else {
        'RefuseNoMatchingGpu'
    }

    return [pscustomobject]@{
        Action          = $action
        MatchedDevices  = $matched
        PresentNvidia   = $presentNvidia
        UnmatchedNvidia = $unmatchedNvidia
        InfDeviceIds    = $infIds
    }
}

function Test-NvInfGpuAbsent {
    [CmdletBinding()]
    param([string]$InfText)

    $presentIds = Get-NvPresentDeviceIds
    $infIds = Get-NvInfDeviceIds -InfText $InfText
    return @(Find-NvPresentInfDevices -PresentInstanceIds $presentIds -InfDeviceIds $infIds).Count -eq 0
}

# Polls $Probe up to $MaxAttempts times when pnputil has just returned so transient PnP start
# states settle before failing install_driver.ps1 / switch_driver.ps1 / bootguard.ps1.
# Returns immediately on the first attempt when Outcome is Started or RebootRequired.
function Wait-NvDriverBindState {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Probe,
        [int]$PnpExit = 0,
        [int]$MaxAttempts = 5,
        [int]$DelaySeconds = 1,
        [scriptblock]$SleepAction = { param([int]$s) Start-Sleep -Seconds $s }
    )

    if ($MaxAttempts -lt 1) { $MaxAttempts = 1 }
    $last = $null
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        $devices = @(& $Probe)
        $last = Test-NvDriverInstallState -BoundDevices $devices -PnpExit $PnpExit
        if ($last.Outcome -eq 'Started' -or $last.Outcome -eq 'RebootRequired') {
            return $last
        }
        if ($attempt -lt $MaxAttempts -and $DelaySeconds -gt 0) {
            & $SleepAction $DelaySeconds
        }
    }
    return $last
}

# The published DriverStore name ("oem12.inf") pnputil printed for the package it just added.
# The surrounding text is localized; the published name is not. Returns $null when absent.
function Get-NvPublishedInfName {
    [CmdletBinding()]
    param([AllowNull()][AllowEmptyString()][string]$PnpUtilOutput)

    if ([string]::IsNullOrEmpty($PnpUtilOutput)) { return $null }
    $m = [regex]::Matches($PnpUtilOutput, '(?i)\boem\d+\.inf\b')
    if ($m.Count -eq 0) { return $null }
    return $m[$m.Count - 1].Value.ToLowerInvariant()
}

# The version field of an INF's "DriverVer = mm/dd/yyyy,a.b.c.d" line, or $null.
function Get-NvInfDriverVersion {
    [CmdletBinding()]
    param([AllowNull()][AllowEmptyString()][string]$InfText)

    if ([string]::IsNullOrEmpty($InfText)) { return $null }
    $m = [regex]::Match($InfText, '(?im)^\s*DriverVer\s*=\s*[^,;\r\n]*,\s*([0-9]+(?:\.[0-9]+){1,3})')
    if ($m.Success) { return $m.Groups[1].Value }
    return $null
}

# The lowest build among an INF's "NTamd64.10.0...<build>" Models sections, or $null without one.
function Get-NvInfMinBuild {
    [CmdletBinding()]
    param([AllowNull()][AllowEmptyString()][string]$InfText)

    if ([string]::IsNullOrEmpty($InfText)) { return $null }
    $m = [regex]::Matches($InfText, '(?im)^\s*\[[^\]\r\n]+\.NTamd64\.10\.0\.\.\.(\d+)\]')
    if ($m.Count -eq 0) { return $null }
    return [int]($m | ForEach-Object { [int]$_.Groups[1].Value } | Measure-Object -Minimum).Minimum
}

# What install_driver.ps1 tells the user when this Windows is older than the INF allows, or $null.
# Without this, pnputil binds no device and the error blames the GPU.
function Get-NvOldWindowsMessage {
    [CmdletBinding()]
    param([AllowNull()][AllowEmptyString()][string]$InfText, [int]$WindowsBuild)

    $min = Get-NvInfMinBuild -InfText $InfText
    if ($null -eq $min -or $WindowsBuild -ge $min) { return $null }
    $needs = if ($min -eq 19041) { 'Windows 10 version 2004 (build 19041)' } else { "Windows build $min" }
    return "This driver needs $needs or later. This PC runs build $WindowsBuild. The driver was not installed."
}

# Pure decision helper for install_driver.ps1: is each present adapter on service
# 'nvdriver_wddm' bound to the package that was just installed, or still to an older one?
# A device is compared by published INF name when both sides are known, else by driver
# version, else it is Unknown. Devices carry InfName and DriverVersion (either may be empty).
#   Matched     every bound device is on the new package
#   Partial     some are and some are not, or one is on another package while another
#               could not be compared (it may be on the new one)
#   Mismatched  every bound device is known to be on another package
#   Unknown     nothing could be compared
function Test-NvDriverPackageBinding {
    [CmdletBinding()]
    param(
        [AllowEmptyCollection()][AllowNull()][object[]]$BoundDevices = @(),
        [AllowNull()][AllowEmptyString()][string]$PublishedInf,
        [AllowNull()][AllowEmptyString()][string]$PackageVersion
    )

    $matched = @(); $other = @(); $unknown = @()
    foreach ($dev in @($BoundDevices | Where-Object { $null -ne $_ })) {
        $inf = "$($dev.InfName)".Trim()
        $ver = "$($dev.DriverVersion)".Trim()
        if ($PublishedInf -and $inf) {
            if ($inf -ieq $PublishedInf) { $matched += $dev } else { $other += $dev }
        } elseif ($PackageVersion -and $ver) {
            if ($ver -eq $PackageVersion) { $matched += $dev } else { $other += $dev }
        } else {
            $unknown += $dev
        }
    }
    $outcome = if ($other.Count -gt 0 -and $matched.Count -gt 0) { 'Partial' }
        elseif ($other.Count -gt 0 -and $unknown.Count -eq 0) { 'Mismatched' }
        elseif ($other.Count -gt 0) { 'Partial' }
        elseif ($matched.Count -gt 0 -and $unknown.Count -eq 0) { 'Matched' }
        elseif ($matched.Count -gt 0) { 'Partial' }
        else { 'Unknown' }
    return [pscustomobject]@{
        Outcome        = $outcome
        MatchedDevices = $matched
        OtherDevices   = $other
        UnknownDevices = $unknown
    }
}

