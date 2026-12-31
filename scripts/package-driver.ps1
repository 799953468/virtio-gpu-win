<#
.SYNOPSIS
    Packages viogpu3d.sys, viogpu3d_umd.dll, viogpu3d.inf, and virtio_icd.json into dist\viogpu3d,
    validates the INF with WDK InfVerif, generates viogpu3d.cat with Inf2Cat, and test-signs
    the driver binaries and catalog with signtool.exe.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    if (-not $SkipBuild) {
        & (Join-Path $PSScriptRoot "build-driver.ps1")
    }

    $WdkRoot = Join-Path $RepoRoot ".wdk\10.0.26100.6584\c"
    $InfVerif = Join-Path $WdkRoot "tools\10.0.26100.0\x64\infverif.exe"
    $Inf2Cat = Join-Path $WdkRoot "bin\10.0.26100.0\x86\Inf2Cat.exe"
    $SignTool = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe"
    $TestPfx = Join-Path $WdkRoot "tools\certificates\OEM_Test_Cert_2017.pfx"

    $DistDir = Join-Path $RepoRoot "dist\viogpu3d"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    Copy-Item -Force (Join-Path $RepoRoot "packaging\viogpu3d.inf") (Join-Path $DistDir "viogpu3d.inf")
    Copy-Item -Force (Join-Path $RepoRoot "packaging\virtio_icd.json") (Join-Path $DistDir "virtio_icd.json")
    Copy-Item -Force (Join-Path $RepoRoot "packaging\virtio_icd32.json") (Join-Path $DistDir "virtio_icd32.json")

    Write-Host "`n[1/3] Validating viogpu3d.inf with WDK InfVerif (/v /w)..." -ForegroundColor Cyan
    & $InfVerif /v /w (Join-Path $DistDir "viogpu3d.inf")
    if ($LASTEXITCODE -ne 0) {
        throw "InfVerif failed with exit code $LASTEXITCODE"
    }

    Write-Host "`n[2/3] Generating viogpu3d.cat with WDK Inf2Cat (Win10 1709-22H2 + Win11 21H2-26H2 + Server 2019-2025)..." -ForegroundColor Cyan
    & $Inf2Cat /driver:"$DistDir" /os:10_RS3_X64,10_RS4_X64,10_RS5_X64,ServerRS5_X64,10_19H1_X64,10_VB_X64,ServerFE_X64,10_CO_X64,10_NI_X64,10_GE_X64,Server2025_X64
    if ($LASTEXITCODE -ne 0) {
        throw "Inf2Cat failed with exit code $LASTEXITCODE"
    }

    Write-Host "`n[3/3] Test-signing viogpu3d.sys, viogpu3d_umd.dll, viogpu3d_umd32.dll, and viogpu3d.cat..." -ForegroundColor Cyan
    if ((Test-Path $SignTool) -and (Test-Path $TestPfx)) {
        foreach ($file in @("viogpu3d.sys", "viogpu3d_umd.dll", "viogpu3d_umd32.dll", "viogpu3d.cat")) {
            $full = Join-Path $DistDir $file
            & $SignTool sign /fd SHA256 /f "$TestPfx" "$full"
            if ($LASTEXITCODE -ne 0) {
                throw "signtool failed for $file"
            }
        }
        Write-Host "PASS: Driver package signed with WDK test certificate at $DistDir" -ForegroundColor Green
    } else {
        Write-Warning "signtool.exe or WDK test PFX not found; skipping test-signing step."
    }

    Get-ChildItem $DistDir | Format-Table Name, Length, LastWriteTime -AutoSize
}
finally {
    Pop-Location
}
