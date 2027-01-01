<#
    Offline regression suite for install_driver.ps1 bind/start decision logic
    (Test-NvDriverInstallState and Wait-NvDriverBindState in umd_registry.ps1).
    Requires no GPU, no admin privileges, and makes no registry or DriverStore changes.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'umd_registry.ps1')

function New-MockGpu {
    param(
        [string]$Name = 'NVIDIA GeForce RTX 5090',
        [string]$InstanceId = 'PCI\VEN_10DE&DEV_2B85\0',
        [string]$Status = 'OK',
        [int]$ProblemCode = 0
    )
    [pscustomobject]@{
        Name        = $Name
        InstanceId  = $InstanceId
        Status      = $Status
        ProblemCode = $ProblemCode
    }
}

function Assert-Eq {
    param($Actual, $Expected, [string]$Label)
    if ($Actual -ne $Expected) {
        throw "FAIL [$Label]: expected '$Expected', got '$Actual'"
    }
}

# 1. No bound GPU (empty list or $null, pnputil 0 and 3010).
$r = Test-NvDriverInstallState -BoundDevices @() -PnpExit 0
Assert-Eq $r.Outcome 'NoBoundDevice' 'empty-exit-0'
$r = Test-NvDriverInstallState -BoundDevices @() -PnpExit 3010
Assert-Eq $r.Outcome 'NoBoundDevice' 'empty-exit-3010'
$r = Test-NvDriverInstallState -BoundDevices $null -PnpExit 0
Assert-Eq $r.Outcome 'NoBoundDevice' 'null-exit-0'

# 2. Single healthy started GPU (exit 0 -> Started; exit 3010 -> RebootRequired).
$okGpu = New-MockGpu -Status 'OK' -ProblemCode 0
$r = Test-NvDriverInstallState -BoundDevices @($okGpu) -PnpExit 0
Assert-Eq $r.Outcome 'Started' 'healthy-exit-0'
Assert-Eq $r.StartedDevices.Count 1 'healthy-started-count'

$r = Test-NvDriverInstallState -BoundDevices @($okGpu) -PnpExit 3010
Assert-Eq $r.Outcome 'RebootRequired' 'healthy-exit-3010'

# 3. Code 14 (CM_PROB_NEED_RESTART) accepted under both pnputil 0 and 3010.
$code14 = New-MockGpu -Status 'Error' -ProblemCode 14
$r = Test-NvDriverInstallState -BoundDevices @($code14) -PnpExit 3010
Assert-Eq $r.Outcome 'RebootRequired' 'code14-exit-3010'
$r = Test-NvDriverInstallState -BoundDevices @($code14) -PnpExit 0
Assert-Eq $r.Outcome 'RebootRequired' 'code14-exit-0'

# 4. Code 43 (failed post-start) and Code 52 (unsigned) fail under both exit codes.
$code43 = New-MockGpu -Status 'Error' -ProblemCode 43
$code52 = New-MockGpu -Status 'Error' -ProblemCode 52
Assert-Eq (Test-NvDriverInstallState -BoundDevices @($code43) -PnpExit 0).Outcome 'Failed' 'code43-exit-0'
Assert-Eq (Test-NvDriverInstallState -BoundDevices @($code43) -PnpExit 3010).Outcome 'Failed' 'code43-exit-3010'
Assert-Eq (Test-NvDriverInstallState -BoundDevices @($code52) -PnpExit 0).Outcome 'Failed' 'code52-exit-0'
Assert-Eq (Test-NvDriverInstallState -BoundDevices @($code52) -PnpExit 3010).Outcome 'Failed' 'code52-exit-3010'

# 5. Non-OK status even with ProblemCode 0 fails.
$degraded = New-MockGpu -Status 'Degraded' -ProblemCode 0
Assert-Eq (Test-NvDriverInstallState -BoundDevices @($degraded) -PnpExit 0).Outcome 'Failed' 'degraded-code0'

# 6. Multi-GPU: one OK + one Code 43 fails and identifies the failed adapter.
$gpu1 = New-MockGpu -InstanceId 'PCI\VEN_10DE&DEV_2B85\1' -Status 'Error' -ProblemCode 43
$r = Test-NvDriverInstallState -BoundDevices @($okGpu, $gpu1) -PnpExit 0
Assert-Eq $r.Outcome 'Failed' 'multi-gpu-one-failed'
Assert-Eq $r.FailedDevices.Count 1 'multi-gpu-failed-count'
Assert-Eq $r.FailedDevices[0].InstanceId 'PCI\VEN_10DE&DEV_2B85\1' 'multi-gpu-failed-id'

# 7. Multi-GPU: one OK + one Code 14 reports RebootRequired.
$gpu1Reboot = New-MockGpu -InstanceId 'PCI\VEN_10DE&DEV_2B85\1' -Status 'Error' -ProblemCode 14
$r = Test-NvDriverInstallState -BoundDevices @($okGpu, $gpu1Reboot) -PnpExit 0
Assert-Eq $r.Outcome 'RebootRequired' 'multi-gpu-one-reboot'

# 8. Wait-NvDriverBindState: returns immediately on first OK attempt (0 sleeps).
$script:calls = 0
$script:sleeps = 0
$r = Wait-NvDriverBindState -PnpExit 0 -MaxAttempts 5 -DelaySeconds 1 -SleepAction { param($s) $script:sleeps++ } -Probe {
    $script:calls++
    @($okGpu)
}
Assert-Eq $r.Outcome 'Started' 'wait-immediate-ok'
Assert-Eq $script:calls 1 'wait-immediate-calls'
Assert-Eq $script:sleeps 0 'wait-immediate-sleeps'

# 9. Wait-NvDriverBindState: settles transient post-pnputil state on attempt 3.
$script:calls = 0
$script:sleeps = 0
$transient = New-MockGpu -Status 'Unknown' -ProblemCode 21
$r = Wait-NvDriverBindState -PnpExit 0 -MaxAttempts 5 -DelaySeconds 1 -SleepAction { param($s) $script:sleeps++ } -Probe {
    $script:calls++
    if ($script:calls -lt 3) { @($transient) } else { @($okGpu) }
}
Assert-Eq $r.Outcome 'Started' 'wait-transient-settles'
Assert-Eq $script:calls 3 'wait-transient-calls'
Assert-Eq $script:sleeps 2 'wait-transient-sleeps'

# 10. Wait-NvDriverBindState: persistent Code 43 exhausts retries and fails.
$script:calls = 0
$script:sleeps = 0
$r = Wait-NvDriverBindState -PnpExit 0 -MaxAttempts 4 -DelaySeconds 1 -SleepAction { param($s) $script:sleeps++ } -Probe {
    $script:calls++
    @($code43)
}
Assert-Eq $r.Outcome 'Failed' 'wait-persistent-code43'
Assert-Eq $script:calls 4 'wait-persistent-calls'
Assert-Eq $script:sleeps 3 'wait-persistent-sleeps'

# 11. Published INF name from pnputil output (text around it is localized).
Assert-Eq (Get-NvPublishedInfName -PnpUtilOutput "Adding driver package:  nvdriver_wddm.inf`r`nDriver package added successfully.`r`nPublished Name:         OEM42.inf`r`n") 'oem42.inf' 'published-name'
Assert-Eq (Get-NvPublishedInfName -PnpUtilOutput "Treiberpaket wurde erfolgreich hinzugefuegt. (Bereits im System vorhanden)`r`nVeroeffentlichter Name: oem7.inf") 'oem7.inf' 'published-name-localized'
Assert-Eq (Get-NvPublishedInfName -PnpUtilOutput 'Failed to add driver package') $null 'published-name-absent'
Assert-Eq (Get-NvPublishedInfName -PnpUtilOutput '') $null 'published-name-empty'

# 12. Package version from the INF.
Assert-Eq (Get-NvInfDriverVersion -InfText "[Version]`r`nClass = Display`r`nDriverVer = 12/25/2026,20.0.16.2602`r`n") '20.0.16.2602' 'inf-version'
Assert-Eq (Get-NvInfDriverVersion -InfText "; DriverVer = 01/01/2020,1.2.3.4`r`nDriverVer=12/25/2026, 20.0.16.2602 ; comment") '20.0.16.2602' 'inf-version-comment'
Assert-Eq (Get-NvInfDriverVersion -InfText "[Version]`r`nClass = Display") $null 'inf-version-absent'

function New-BoundGpu {
    param([string]$InfName, [string]$DriverVersion, [string]$InstanceId = 'PCI\VEN_10DE&DEV_2B85\0')
    [pscustomobject]@{ Name = 'NVIDIA GeForce RTX 5090'; InstanceId = $InstanceId; Status = 'OK'; ProblemCode = 0
                       InfName = $InfName; DriverVersion = $DriverVersion }
}

# 13. Issue #200: an older nvdriver package still holds the GPU -> Mismatched, by INF name.
$old = New-BoundGpu -InfName 'oem11.inf' -DriverVersion '20.0.16.2594'
$r = Test-NvDriverPackageBinding -BoundDevices @($old) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595'
Assert-Eq $r.Outcome 'Mismatched' 'binding-old-package'
Assert-Eq $r.OtherDevices.Count 1 'binding-old-package-count'

# 14. The new package bound -> Matched; the INF name decides even when versions are equal.
$new = New-BoundGpu -InfName 'OEM12.INF' -DriverVersion '20.0.16.2595'
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($new) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595').Outcome 'Matched' 'binding-new-package'
$sameVer = New-BoundGpu -InfName 'oem11.inf' -DriverVersion '20.0.16.2595'
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($sameVer) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595').Outcome 'Mismatched' 'binding-same-version-other-inf'

# 15. Published name unknown: fall back to the driver version.
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($old) -PublishedInf $null -PackageVersion '20.0.16.2595').Outcome 'Mismatched' 'binding-version-fallback-old'
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($new) -PublishedInf '' -PackageVersion '20.0.16.2595').Outcome 'Matched' 'binding-version-fallback-new'

# 16. Nothing to compare -> Unknown (a warning in the installer, not a failure).
$blank = New-BoundGpu -InfName '' -DriverVersion ''
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($blank) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595').Outcome 'Unknown' 'binding-unknown'
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($new) -PublishedInf $null -PackageVersion $null).Outcome 'Unknown' 'binding-no-reference'
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @() -PublishedInf 'oem12.inf' -PackageVersion '1.0').Outcome 'Unknown' 'binding-empty'
# A device from the older probe shape (no InfName / DriverVersion members) is Unknown too.
Assert-Eq (Test-NvDriverPackageBinding -BoundDevices @($okGpu) -PublishedInf 'oem12.inf' -PackageVersion '1.0').Outcome 'Unknown' 'binding-legacy-shape'

# 17. Two GPUs, one on each package -> Partial; one matched and one unreadable -> Partial.
$second = New-BoundGpu -InfName 'oem11.inf' -DriverVersion '20.0.16.2594' -InstanceId 'PCI\VEN_10DE&DEV_2B85\1'
$r = Test-NvDriverPackageBinding -BoundDevices @($new, $second) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595'
Assert-Eq $r.Outcome 'Partial' 'binding-partial'
Assert-Eq $r.OtherDevices[0].InstanceId 'PCI\VEN_10DE&DEV_2B85\1' 'binding-partial-id'
$r = Test-NvDriverPackageBinding -BoundDevices @($new, $blank) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595'
Assert-Eq $r.Outcome 'Partial' 'binding-partial-unknown'
Assert-Eq $r.OtherDevices.Count 0 'binding-partial-unknown-other'

# 18. One GPU on another package and one unreadable: the unreadable one may be on the new
# package, so this is Partial (a warning), not Mismatched (a failure).
$r = Test-NvDriverPackageBinding -BoundDevices @($old, $blank) -PublishedInf 'oem12.inf' -PackageVersion '20.0.16.2595'
Assert-Eq $r.Outcome 'Partial' 'binding-other-plus-unknown'
Assert-Eq $r.OtherDevices.Count 1 'binding-other-plus-unknown-other'
Assert-Eq $r.UnknownDevices.Count 1 'binding-other-plus-unknown-unknown'

# 19. Get-NvInfDeviceIds: NVIDIA device ids of the INF, upper case, once each.
$inf = @"
[NVIDIA.NTamd64.10.0...22000]
%NVIDIA_DEV.2B85% = nvdriver_wddm, PCI\VEN_10DE&DEV_2B85
%NVIDIA_DEV.2b87% = nvdriver_wddm, PCI\VEN_10DE&DEV_2b87&SUBSYS_00001458
%NVIDIA_DEV.2B85.ALT% = nvdriver_wddm, PCI\VEN_10DE&DEV_2B85&REV_A1
"@
$ids = @(Get-NvInfDeviceIds -InfText $inf)
Assert-Eq $ids.Count 2 'inf-ids-count'
Assert-Eq ($ids -contains 'VEN_10DE&DEV_2B85') $true 'inf-ids-2b85'
Assert-Eq ($ids -contains 'VEN_10DE&DEV_2B87') $true 'inf-ids-2b87-upper'
Assert-Eq (@(Get-NvInfDeviceIds -InfText '')).Count 0 'inf-ids-empty'

# 20. Find-NvPresentInfDevices: an eGPU enclosure that is switched off leaves no listed GPU
# present (other NVIDIA functions and other GPUs do not count); a present listed GPU does.
$off = @('PCI\VEN_1002&DEV_13C0&SUBSYS_00000000\0', 'PCI\VEN_1002&DEV_7550\4&1', 'USB\VID_046D&PID_C52B\5')
Assert-Eq (@(Find-NvPresentInfDevices -PresentInstanceIds $off -InfDeviceIds $ids)).Count 0 'absent-enclosure-off'
$audio = @('PCI\VEN_10DE&DEV_22E8&SUBSYS_41B61458\6&1')
Assert-Eq (@(Find-NvPresentInfDevices -PresentInstanceIds ($off + $audio) -InfDeviceIds $ids)).Count 0 'absent-other-nvidia-function'
$on = $off + @('PCI\VEN_10DE&DEV_2B85&SUBSYS_41B61458&REV_A1\6&2')
$hit = @(Find-NvPresentInfDevices -PresentInstanceIds $on -InfDeviceIds $ids)
Assert-Eq $hit.Count 1 'present-enclosure-on'
Assert-Eq $hit[0] 'PCI\VEN_10DE&DEV_2B85&SUBSYS_41B61458&REV_A1\6&2' 'present-instance-id'

# 21. Incomplete evidence must never authorize staging-only success.
foreach ($case in @(
    @{ PresentInstanceIds = $null; InfDeviceIds = $ids }
    @{ PresentInstanceIds = @(); InfDeviceIds = $ids }
    @{ PresentInstanceIds = $off + @(' '); InfDeviceIds = $ids }
    @{ PresentInstanceIds = $on; InfDeviceIds = @() }
)) {
    $failed = $false
    try { Find-NvPresentInfDevices @case | Out-Null }
    catch { $failed = $_.Exception.Message -like 'Cannot determine GPU presence:*' }
    Assert-Eq $failed $true 'reject-unknown-presence'
}

# 22. Both providers can report a nonterminating error even after returning unrelated devices.
& {
    $ErrorActionPreference = 'Continue'
    function Get-Command { param($Name, $ErrorAction) $usePnp }
    function Get-PnpDevice {
        [CmdletBinding()] param([switch]$PresentOnly)
        if ($partial) { [pscustomobject]@{ InstanceId = $off[0] } }
        Write-Error 'PnP failed'
    }
    function Get-CimInstance {
        [CmdletBinding()] param($ClassName, $Filter)
        if ($partial) { [pscustomobject]@{ PNPDeviceID = $off[0] } }
        Write-Error 'CIM failed'
    }
    $writes = [System.Collections.ArrayList]::new()
    function Set-NvUmdRegistryValues { [void]$writes.Add($args) }
    foreach ($usePnp in $true, $false) {
        $expected = if ($usePnp) { 'PnP failed' } else { 'CIM failed' }
        foreach ($partial in $true, $false) {
            $failure = $null
            $absent = $null
            try { $absent = Test-NvInfGpuAbsent -InfText $inf }
            catch { $failure = $_.Exception.Message }
            Assert-Eq $failure $expected "provider-pnp-$usePnp-partial-$partial"
            Assert-Eq $absent $null 'provider-error-no-staging-verdict'
            Assert-Eq $writes.Count 0 'provider-error-no-registry-write'
        }
    }
}

# 23. Issue #704: unmatched GPU (e.g. RTX 4070 DEV_2786) is refused BEFORE staging or pnputil /install.
$rtx4070 = $off + @('PCI\VEN_10DE&DEV_2786&SUBSYS_40C61458&REV_A1\4&29C98C66&0&0030')
$pf = Test-NvInstallPreflight -PresentInstanceIds $rtx4070 -InfText $inf
Assert-Eq $pf.Action 'RefuseNoMatchingGpu' 'preflight-unmatched-4070-refuse'
Assert-Eq $pf.MatchedDevices.Count 0 'preflight-unmatched-4070-matched-count'
Assert-Eq ($pf.UnmatchedNvidia -contains 'VEN_10DE&DEV_2786') $true 'preflight-unmatched-4070-reported'

# 24. -AllowAbsentGpu with only unmatched or no listed GPUs stages without /install (no device restart).
$pf = Test-NvInstallPreflight -PresentInstanceIds $rtx4070 -InfText $inf -AllowAbsentGpu
Assert-Eq $pf.Action 'StageOnly' 'preflight-unmatched-4070-allow-absent'
$pf = Test-NvInstallPreflight -PresentInstanceIds $off -InfText $inf -AllowAbsentGpu
Assert-Eq $pf.Action 'StageOnly' 'preflight-no-nvidia-allow-absent'
Assert-Eq $pf.PresentNvidia.Count 0 'preflight-no-nvidia-count'

# 25. No NVIDIA GPUs present without -AllowAbsentGpu refuses cleanly.
$pf = Test-NvInstallPreflight -PresentInstanceIds $off -InfText $inf
Assert-Eq $pf.Action 'RefuseNoMatchingGpu' 'preflight-no-nvidia-refuse'
Assert-Eq $pf.UnmatchedNvidia.Count 0 'preflight-no-nvidia-unmatched-empty'

# 26. Present listed GPU (alone or alongside an unmatched GPU) proceeds to Install.
$pf = Test-NvInstallPreflight -PresentInstanceIds $on -InfText $inf
Assert-Eq $pf.Action 'Install' 'preflight-matched-5090'
Assert-Eq $pf.MatchedDevices.Count 1 'preflight-matched-5090-count'
$mixed = $rtx4070 + @('PCI\VEN_10DE&DEV_2B85&SUBSYS_41B61458&REV_A1\6&2')
$pf = Test-NvInstallPreflight -PresentInstanceIds $mixed -InfText $inf -AllowAbsentGpu
Assert-Eq $pf.Action 'Install' 'preflight-mixed-gpus-still-installs'
Assert-Eq $pf.MatchedDevices.Count 1 'preflight-mixed-matched-count'
Assert-Eq ($pf.UnmatchedNvidia -contains 'VEN_10DE&DEV_2786') $true 'preflight-mixed-reports-unmatched'

# 27. Incomplete device inventory fails preflight closed (throws, never stages or installs).
$pfFailed = $false
try { Test-NvInstallPreflight -PresentInstanceIds @() -InfText $inf | Out-Null }
catch { $pfFailed = $_.Exception.Message -like 'Cannot determine GPU presence:*' }
Assert-Eq $pfFailed $true 'preflight-empty-inventory-throws'

# 28. install_driver.ps1 parses cleanly and runs preflight before BuildFromSource cert creation,
#     Import-Certificate, and pnputil /add-driver.
$installerPath = Join-Path $PSScriptRoot 'install_driver.ps1'
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($installerPath, [ref]$tokens, [ref]$parseErrors)
Assert-Eq $parseErrors.Count 0 'installer-parses-cleanly'
$commands = @($ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true))
$buildPreflightCmd = $commands | Where-Object { $_.GetCommandName() -eq 'Invoke-NvPreflightOrThrow' -and $_.Extent.Text -like '*-TargetInfPath $SourceInf*' } | Select-Object -First 1
$validateCmd = $commands | Where-Object { $_.Extent.Text -eq '& $Validate' } | Select-Object -First 1
$certCreateCmd = $commands | Where-Object { $_.GetCommandName() -eq 'New-SelfSignedCertificate' } | Select-Object -First 1
$pkgPreflightCmd = $commands | Where-Object { $_.GetCommandName() -eq 'Invoke-NvPreflightOrThrow' -and $_.Extent.Text -like '*-TargetInfPath $InfPath*' } | Select-Object -First 1
$certImportCmd = $commands | Where-Object { $_.GetCommandName() -eq 'Import-Certificate' } | Select-Object -First 1
$pnpAddCmd = $commands | Where-Object { $_.GetCommandName() -eq 'pnputil' -and $_.Extent.Text -like '* /add-driver *' } | Select-Object -First 1
Assert-Eq ($null -ne $buildPreflightCmd -and $null -ne $validateCmd -and $null -ne $certCreateCmd) $true 'installer-build-commands-present'
Assert-Eq ($null -ne $pkgPreflightCmd -and $null -ne $certImportCmd -and $null -ne $pnpAddCmd) $true 'installer-install-commands-present'
Assert-Eq ($buildPreflightCmd.Extent.StartOffset -lt $validateCmd.Extent.StartOffset -and $validateCmd.Extent.StartOffset -lt $certCreateCmd.Extent.StartOffset) $true 'preflight-before-build-and-cert-creation'
Assert-Eq ($pkgPreflightCmd.Extent.StartOffset -gt $certCreateCmd.Extent.StartOffset -and $pkgPreflightCmd.Extent.StartOffset -lt $certImportCmd.Extent.StartOffset -and $certImportCmd.Extent.StartOffset -lt $pnpAddCmd.Extent.StartOffset) $true 'preflight-before-cert-import-and-pnputil'

# 29. A Windows older than the INF's lowest OS target is named; every other one passes.
$targets = "[Manufacturer]`r`n%P% = M,NTamd64.10.0...22000,NTamd64.10.0...19041,NTamd64.10.0...26100`r`n" +
    "[M.NTamd64.10.0...22000]`r`n[M.NTamd64.10.0...19041]`r`n[M.NTamd64.10.0...26100]`r`n"
Assert-Eq (Get-NvInfMinBuild -InfText $targets) 19041 'inf-min-build-lowest'
Assert-Eq (Get-NvInfMinBuild -InfText "; [M.NTamd64.10.0...17763]`r`n[Version]") $null 'inf-min-build-none'
Assert-Eq (Get-NvOldWindowsMessage -InfText '[Version]' -WindowsBuild 10240) $null 'inf-without-os-target'
foreach ($build in 19041, 19045, 26100) {
    Assert-Eq (Get-NvOldWindowsMessage -InfText $targets -WindowsBuild $build) $null "windows-$build"
}
foreach ($build in 9600, 18363) {
    Assert-Eq (Get-NvOldWindowsMessage -InfText $targets -WindowsBuild $build) `
        "This driver needs Windows 10 version 2004 (build 19041) or later. This PC runs build $build. The driver was not installed." "windows-$build"
}

# 30. The installer's own steps refuse an old Windows first, with every switch: before they look for
# GPUs, build, switch on test signing, import a certificate or call pnputil. They run here from after
# -Uninstall, which has to work on every Windows, to the test-signing step. The build and the commands
# for boot settings, certificates and drivers throw instead, and so does exit.
$repoRoot = Split-Path -Parent $PSScriptRoot
$shippedInf = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'packaging/inf/nvdriver_wddm.inf')
$limit = Get-NvInfMinBuild -InfText $shippedInf
$steps = @(); $started = $false
foreach ($statement in $ast.EndBlock.Statements) {
    if ($started) { $steps += $statement.Extent.Text }
    if ($statement.Extent.Text -match '^if \(\$Uninstall\)') { $started = $true }
    if ($started -and $statement.Extent.Text -match '^if \(-not \$SkipTestSigningCheck\)') { break }
}
Assert-Eq ("$($steps | Select-Object -Last 1)" -match '^if \(-not \$SkipTestSigningCheck\)') $true 'installer-steps-found'
Assert-Eq ($ast.Extent.Text.IndexOf('CurrentBuildNumber') -gt $ast.Extent.Text.IndexOf('if ($Uninstall) {')) $true 'uninstall-has-no-windows-check'
$steps = ($steps -join "`n").Replace('$PSScriptRoot', '$ToolsDir').Replace('& $Validate', "throw 'reached the build'")
$steps = [scriptblock]::Create(($steps -replace '\bexit (\d)', 'throw "exit $1"'))
foreach ($flag in '', 'AllowAbsentGpu', 'SkipTestSigningCheck', 'EnableTestSigning') {
    foreach ($fromSource in $true, $false) {
        # A package is checked against its own INF, which can have another limit than the repository's.
        $testInf = if ($fromSource) { $shippedInf } else { $shippedInf.Replace("10.0...$limit", "10.0...$($limit + 500)") }
        foreach ($build in 9600, ($limit - 1), $limit, 99999) {
            $want = Get-NvOldWindowsMessage -InfText $testInf -WindowsBuild $build
            $isOld = $null -ne $want
            if (-not $isOld) { $want = if ($fromSource) { 'reached the build' } elseif ($flag -ne 'SkipTestSigningCheck') { 'reached bcdedit' } }
            $said = $null
            try {
                & {
                    param($BuildFromSource, $PackageDir, $ToolsDir)
                    if ($flag) { Set-Variable $flag $true }
                    function Write-Host { }
                    function Test-Path { $true }
                    function Get-Content {
                        param([switch]$Raw, $LiteralPath)
                        $wanted = if ($fromSource) { '*packaging?inf?nvdriver_wddm.inf' } else { 'release?nvdriver_wddm.inf' }
                        if ($LiteralPath -notlike $wanted) { throw "read $LiteralPath" }
                        $testInf
                    }
                    function Get-ItemProperty {
                        param($LiteralPath)
                        if ($LiteralPath -ne 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion') { throw "read $LiteralPath" }
                        [pscustomobject]@{ CurrentBuildNumber = "$build" }
                    }
                    function Get-PnpDevice {
                        if ($isOld) { throw 'looked for GPUs' }
                        [pscustomobject]@{ InstanceId = 'PCI\VEN_10DE&DEV_2B85&SUBSYS_41B61458&REV_A1\6&2' }
                    }
                    foreach ($command in 'bcdedit', 'pnputil', 'certutil', 'Import-Certificate', 'New-SelfSignedCertificate') {
                        Set-Item "function:$command" ([scriptblock]::Create("throw 'reached $command'"))
                    }
                    . $steps
                } $fromSource $(if ($fromSource) { '' } else { 'release' }) $PSScriptRoot
            } catch { $said = $_.Exception.Message }
            Assert-Eq $said $want "installer-$flag-from-source-$fromSource-windows-$build"
        }
    }
}

# 31. The MSI refuses the same builds with the same sentence. MSI property names are case-sensitive.
# Secure: otherwise the build that a standard user's wizard reads does not reach the elevated side.
$product = ([xml](Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'packaging/msi/nvdriver_wddm.wxs'))).Wix.Product
$rule = @($product.Condition | Where-Object { $_.InnerText -match 'WINDOWSBUILDNUMBER' })
Assert-Eq $rule.Count 1 'msi-one-build-condition'
Assert-Eq ($rule[0].InnerText.Trim() -ceq "Installed OR WINDOWSBUILDNUMBER >= $limit") $true 'msi-min-build'
$sentence = (Get-NvOldWindowsMessage -InfText $shippedInf -WindowsBuild 1).Replace('runs build 1.', 'runs build [WINDOWSBUILDNUMBER].')
Assert-Eq ($rule[0].Message -ceq $sentence) $true 'msi-message'
$property = @($product.Property | Where-Object { $_.Id -ceq 'WINDOWSBUILDNUMBER' })[0]
Assert-Eq $property.Secure 'yes' 'msi-build-secure'
$search = $property.RegistrySearch
Assert-Eq "$($search.Root)\$($search.Key)\$($search.Name) $($search.Type)" 'HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\CurrentBuildNumber raw' 'msi-build-search'

Write-Host 'PASS install_driver bind/start, retry, package-binding, absent-GPU, preflight and Windows version tests (31 cases)'
