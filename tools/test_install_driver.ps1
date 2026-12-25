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

Write-Host 'PASS install_driver bind/start decision and retry tests (10 cases)'
