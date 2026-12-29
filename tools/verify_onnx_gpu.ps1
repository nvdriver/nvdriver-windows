<#
.SYNOPSIS
    User-mode GPU check: DXGI adapters, ONNX Runtime DirectML (D3D12) and ONNX Runtime CUDA.
.DESCRIPTION
    Exercises the driver from user mode through two independent stacks (D3D12 via DirectML, and
    CUDA) and compares both with a CPU run of the same input (max_abs_err, cos_sim), plus the
    fastest and median time of N runs. Run as a normal user; no Administrator rights needed.

    The first run creates two Python venvs under -WorkDir (the DirectML and CUDA builds of
    ONNX Runtime cannot share one; the CUDA one pulls NVIDIA's CUDA/cuDNN runtime wheels, about
    1 GB) and downloads ResNet-50 v1 (opset 12) from the ONNX model zoo. Later runs reuse them.
    Nothing is written into the repository tree outside -WorkDir (default: target\onnx_gpu,
    ignored by git). Ctrl+C keeps everything already written to the log.

    Each GPU run is bounded by -TimeoutSec (AGENTS.md). On a timeout the run is stopped and no
    further GPU stack is tested: check for a TDR or bugcheck before running again. Each venv
    must run its own GPU check (DirectML or CUDA); a missing provider is a failure. DirectML
    uses the first NVIDIA DXGI adapter, or the DXGI adapter index given with -DmlAdapter.

    Requires Python 3.10+ with the py launcher.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File tools\verify_onnx_gpu.ps1
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 100000)][int]$Runs = 20,
    [ValidateRange(30, 86400)][int]$TimeoutSec = 900,
    [ValidateRange(-1, 63)][int]$DmlAdapter = -1,
    [string]$WorkDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$Root = if ($WorkDir) { $WorkDir } else { Join-Path $RepoRoot "target\onnx_gpu" }
New-Item -ItemType Directory -Force -Path $Root | Out-Null
$Log = Join-Path $Root ("logs\verify_onnx_gpu_{0}.txt" -f (Get-Date -Format "yyyyMMdd_HHmmss"))
New-Item -ItemType Directory -Force -Path (Join-Path $Root "logs") | Out-Null
$Model = Join-Path $Root "resnet50-v1-12.onnx"
$ModelUrl = "https://github.com/onnx/models/raw/main/validated/vision/classification/resnet/model/resnet50-v1-12.onnx"

if (-not (Test-Path $Model)) {
    # Download to a .part file first, so an interrupted download is never taken for the model.
    Write-Host "Downloading $ModelUrl ..."
    $part = "$Model.part"
    Invoke-WebRequest -UseBasicParsing -Uri $ModelUrl -OutFile $part
    Move-Item -Force $part $Model
}

$envs = @(
    @{ Name = "venv-dml"; Packages = @("onnxruntime-directml", "onnx", "numpy"); Dxgi = $true; Require = "DirectML" },
    @{ Name = "venv-cuda"; Packages = @("onnxruntime-gpu[cuda,cudnn]", "onnx", "numpy"); Dxgi = $false; Require = "CUDA" }
)
$rc = 0
foreach ($e in $envs) {
    $venv = Join-Path $Root $e.Name
    $py = Join-Path $venv "Scripts\python.exe"
    $ready = Join-Path $venv "ready.txt"
    # ready.txt is written only after setup finished. Without it, a venv left by an interrupted
    # setup is removed and created again: python.exe alone does not mean pip or the packages exist.
    if (-not (Test-Path $ready)) {
        Write-Host "Setting up $venv ..."
        if (Test-Path $venv) { Remove-Item -Recurse -Force $venv }
        py -3 -m venv $venv
        if ($LASTEXITCODE -ne 0) { throw "creating $venv failed" }
        & $py -m pip install --upgrade pip
        if ($LASTEXITCODE -ne 0) { throw "pip upgrade failed in $venv" }
        & $py -m pip install @($e.Packages)
        if ($LASTEXITCODE -ne 0) { throw "pip install failed in $venv" }
        Set-Content -Path $ready -Value (Get-Date)
    }
    Add-Content -Path $Log -Value "===== $($e.Name)"
    $a = @((Join-Path $PSScriptRoot "verify_onnx_gpu.py"), "--model", $Model, "--runs", $Runs, "--log", $Log, "--require", $e.Require)
    if ($e.Dxgi) { $a += "--dxgi" }
    if ($e.Dxgi -and $DmlAdapter -ge 0) { $a += @("--dml-adapter", $DmlAdapter) }
    $quoted = ($a | ForEach-Object { '"' + $_ + '"' }) -join " "
    $p = Start-Process -FilePath $py -ArgumentList $quoted -NoNewWindow -PassThru
    $null = $p.Handle  # keeps ExitCode readable after the process ends (Windows PowerShell 5.1)
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        & taskkill.exe /T /F /PID $p.Id | Out-Null
        $msg = "TIMEOUT: $($e.Name) did not finish within $TimeoutSec s; stopped, no further GPU stack tested. Check for a TDR or bugcheck before running again."
        Write-Host $msg -ForegroundColor Red
        Add-Content -Path $Log -Value $msg
        $rc = 1
        break
    }
    if ($p.ExitCode -ne 0) { $rc = 1 }
}
Write-Host ""
Write-Host ("Overall: " + $(if ($rc -eq 0) { "PASS" } else { "FAILURES (see above)" })) -ForegroundColor $(if ($rc -eq 0) { "Green" } else { "Red" })
Write-Host "Log: $Log"
exit $rc
