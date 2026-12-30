<#
.SYNOPSIS
    Installs, tests, or uninstalls the test-signed VirtIO-GPU 3D Rust driver on a local Windows VM.
.DESCRIPTION
    Must be run from an Administrator PowerShell prompt.
    Step 1 (once, requires reboot): .\scripts\install-local-test.ps1 -Prepare
    Step 2 (after reboot):          .\scripts\install-local-test.ps1 -Install
    Rollback if needed:             .\scripts\install-local-test.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [switch]$Prepare,
    [switch]$Install,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    throw "Please run this script from an Administrator PowerShell window."
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$CertDir = Join-Path $RepoRoot ".wdk\10.0.26100.6584\c\tools\certificates"
$DistDir = Join-Path $RepoRoot "dist\viogpu3d"
$InfPath = Join-Path $DistDir "viogpu3d.inf"
$CtlPath = Join-Path $DistDir "viogpu-ctl.exe"

if (-not ($Prepare -or $Install -or $Uninstall)) {
    Write-Host "Usage:" -ForegroundColor Yellow
    Write-Host "  1. .\scripts\install-local-test.ps1 -Prepare    # Trust WDK test cert + enable testsigning (then reboot)"
    Write-Host "  2. .\scripts\install-local-test.ps1 -Install    # Install viogpu3d.inf and run live 3D tests"
    Write-Host "  3. .\scripts\install-local-test.ps1 -Uninstall  # Remove viogpu3d driver package and restore BasicDisplay"
    exit 0
}

if ($Prepare) {
    Write-Host "[1/2] Importing WDK 2017 test certificate chain..." -ForegroundColor Cyan
    certutil -addstore -f Root (Join-Path $CertDir "OEM_Root_CA_2017.cer")
    certutil -addstore -f CA (Join-Path $CertDir "OEM_Intermediate_Cert_2017.cer")
    certutil -addstore -f TrustedPublisher (Join-Path $CertDir "OEM_Test_Cert_2017.cer")

    Write-Host "`n[2/2] Enabling Windows test-signing mode (bcdedit /set testsigning on)..." -ForegroundColor Cyan
    bcdedit /set testsigning on
    if ($LASTEXITCODE -ne 0) {
        throw "bcdedit /set testsigning on failed. Ensure Secure Boot is disabled in VM firmware."
    }

    Write-Host "`nPreparation complete! Please REBOOT Windows now, then run:" -ForegroundColor Green
    Write-Host "  .\scripts\install-local-test.ps1 -Install" -ForegroundColor Yellow
    exit 0
}

if ($Install) {
    $startOpts = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Control").SystemStartOptions
    if ($startOpts -notmatch "TESTSIGNING") {
        throw "TESTSIGNING is not active yet! Run -Prepare and reboot the VM first."
    }
    if (-not (Test-Path $InfPath)) {
        throw "Driver package not found at $InfPath. Run .\scripts\package-driver.ps1 first."
    }

    Write-Host "[1/4] Purging any older viogpu3d.inf packages from DriverStore..." -ForegroundColor Cyan
    $enumOut = pnputil /enum-drivers | Out-String
    $blocks = $enumOut -split "\r?\n\r?\n"
    foreach ($blk in $blocks) {
        if ($blk -match "viogpu3d\.inf" -and $blk -match "(oem\d+\.inf)") {
            $oldOem = $Matches[1]
            Write-Host "  Removing previous package $oldOem..." -ForegroundColor Yellow
            pnputil /delete-driver $oldOem /uninstall /force | Out-Null
        }
    }

    Write-Host "`n[2/4] Installing latest viogpu3d.inf via pnputil..." -ForegroundColor Cyan
    pnputil /add-driver "$InfPath" /install

    Write-Host "`n[3/4] Checking VirtIO-GPU PnP device status & Ring 0 boot telemetry..." -ForegroundColor Cyan
    Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } |
        Format-Table Status, Problem, FriendlyName, InstanceId -AutoSize
    Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d" -ErrorAction SilentlyContinue |
        Select-Object DiagStage, DiagBarMask, DiagInitErr, DiagFeatLo, DiagFeatHi, DiagCaps, DiagQai |
        Format-List

    Write-Host "`n[4/4] Querying live viogpu3d.sys via viogpu-ctl..." -ForegroundColor Cyan
    & $CtlPath info
    & $CtlPath test-3d
    & $CtlPath test-d3d11
    & $CtlPath test-render
    exit 0
}

if ($Uninstall) {
    Write-Host "Searching installed viogpu3d.inf packages..." -ForegroundColor Cyan
    $enumOut = pnputil /enum-drivers | Out-String
    $blocks = $enumOut -split "\r?\n\r?\n"
    foreach ($blk in $blocks) {
        if ($blk -match "viogpu3d\.inf" -and $blk -match "(oem\d+\.inf)") {
            $oem = $Matches[1]
            Write-Host "Removing $oem..." -ForegroundColor Yellow
            pnputil /delete-driver $oem /uninstall /force
        }
    }
    pnputil /scan-devices
    Get-PnpDevice -Class Display | Format-Table Status, FriendlyName, InstanceId -AutoSize
}
