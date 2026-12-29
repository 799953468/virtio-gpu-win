<#
.SYNOPSIS
    Compiles and runs the C ABI verifiers against Microsoft WDK 10.0.26100 headers
    to guarantee Rust `wddm-sys` matches WDDM 2.0 KMD and D3D11 UMD binary layouts.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$WdkInc = Join-Path $RepoRoot ".wdk\10.0.26100.6584\c\Include\10.0.26100.0"

if (-not (Test-Path (Join-Path $WdkInc "km\dispmprt.h"))) {
    & (Join-Path $PSScriptRoot "setup-wdk.ps1")
}

$VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$VsPath = & $VsWhere -latest -products * -property installationPath
$VcVars = Join-Path $VsPath "VC\Auxiliary\Build\vcvars64.bat"

$OutDir = Join-Path $RepoRoot "target\abi-check"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$KmdSrc = Join-Path $RepoRoot "tools\verify-wddm-abi\verify_kmd_abi.c"
$UmdSrc = Join-Path $RepoRoot "tools\verify-wddm-abi\verify_umd_abi.c"
$KmdExe = Join-Path $OutDir "verify_kmd_abi.exe"
$UmdExe = Join-Path $OutDir "verify_umd_abi.exe"

cmd /c "call `"$VcVars`" >nul && cl.exe /nologo /w /I`"$WdkInc\km`" /I`"$WdkInc\shared`" /I`"$WdkInc\km\crt`" `"$KmdSrc`" /Fe:`"$KmdExe`" /Fo:`"$OutDir\verify_kmd_abi.obj`" && `"$KmdExe`""
if ($LASTEXITCODE -ne 0) { throw "KMD ABI verification failed!" }

cmd /c "call `"$VcVars`" >nul && cl.exe /nologo /w /I`"$WdkInc\um`" /I`"$WdkInc\shared`" `"$UmdSrc`" /Fe:`"$UmdExe`" /Fo:`"$OutDir\verify_umd_abi.obj`" && `"$UmdExe`""
if ($LASTEXITCODE -ne 0) { throw "UMD ABI verification failed!" }
