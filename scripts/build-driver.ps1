<#
.SYNOPSIS
    Builds viogpu3d.sys (KMD), viogpu3d_umd.dll (UMD), and viogpu-ctl.exe in release mode,
    verifies WDDM ABI against WDK 10.0.26100 headers, and audits PE headers/imports/exports.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    & (Join-Path $PSScriptRoot "setup-wdk.ps1")
    & (Join-Path $PSScriptRoot "verify-abi.ps1")

    Write-Host "`n[1/4] Running workspace unit & E2E tests..." -ForegroundColor Cyan
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    Write-Host "`n[2/4] Building viogpu3d-kmd (Ring 0 WDDM 2.0 viogpu3d.sys)..." -ForegroundColor Cyan
    cargo build -p viogpu3d-kmd --release
    if ($LASTEXITCODE -ne 0) { throw "viogpu3d-kmd build failed" }

    Write-Host "`n[3/4] Building viogpu3d-umd (x64 + x86 WoW64, D3D9/D3D11 UMD + Venus Vulkan ICD, static CRT) and viogpu-ctl..." -ForegroundColor Cyan
    $prevRustFlags = $env:RUSTFLAGS
    $env:RUSTFLAGS = if ($prevRustFlags) { "$prevRustFlags -C target-feature=+crt-static" } else { "-C target-feature=+crt-static" }
    try {
        cargo build -p viogpu3d-umd -p viogpu-ctl --release
        if ($LASTEXITCODE -ne 0) { throw "viogpu3d-umd/viogpu-ctl (x64) build failed" }

        cargo build -p viogpu3d-umd --release --target i686-pc-windows-msvc
        if ($LASTEXITCODE -ne 0) { throw "viogpu3d-umd (x86 WoW64) build failed" }
    }
    finally {
        $env:RUSTFLAGS = $prevRustFlags
    }

    Write-Host "`n[4/4] Auditing PE headers, kernel imports, and UMD exports..." -ForegroundColor Cyan
    $DistDir = Join-Path $RepoRoot "dist\viogpu3d"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    $SysDst = Join-Path $DistDir "viogpu3d.sys"
    $UmdDst = Join-Path $DistDir "viogpu3d_umd.dll"
    $Umd32Dst = Join-Path $DistDir "viogpu3d_umd32.dll"
    $CtlDst = Join-Path $DistDir "viogpu-ctl.exe"

    Copy-Item -Force (Join-Path $RepoRoot "target\release\viogpu3d.exe") $SysDst
    Copy-Item -Force (Join-Path $RepoRoot "target\release\viogpu3d_umd.dll") $UmdDst
    Copy-Item -Force (Join-Path $RepoRoot "target\i686-pc-windows-msvc\release\viogpu3d_umd.dll") $Umd32Dst
    Copy-Item -Force (Join-Path $RepoRoot "target\release\viogpu-ctl.exe") $CtlDst

    $VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $VsPath = & $VsWhere -latest -products * -property installationPath
    $VcVars = Join-Path $VsPath "VC\Auxiliary\Build\vcvars64.bat"

    $SysSrc = Join-Path $RepoRoot "target\release\viogpu3d.exe"
    $kmdHeaders = cmd /c "call `"$VcVars`" >nul && dumpbin /headers `"$SysSrc`"" | Out-String
    if ($kmdHeaders -notmatch "1 subsystem \(Native\)") {
        throw "viogpu3d.sys does NOT have Native subsystem!"
    }
    if ($kmdHeaders -notmatch "entry point.*DriverEntry") {
        throw "viogpu3d.sys entry point is NOT DriverEntry!"
    }

    $kmdImports = cmd /c "call `"$VcVars`" >nul && dumpbin /imports `"$SysDst`"" | Out-String
    if ($kmdImports -match "KERNEL32|VCRUNTIME|api-ms-win") {
        throw "viogpu3d.sys unexpectedly imports user-mode DLLs!"
    }
    if ($kmdImports -notmatch "ntoskrnl\.exe") {
        throw "viogpu3d.sys missing ntoskrnl.exe imports!"
    }
    if ($kmdImports -match "__chkstk") {
        throw "KERNEL STACK SAFETY FAIL: viogpu3d.sys imports __chkstk (a function allocates >= 4 KiB on the 24 KiB Windows kernel stack)!"
    }
    if ($kmdImports -match "ExAllocatePool2") {
        throw "MULTI-OS COMPAT FAIL: viogpu3d.sys imports ExAllocatePool2 (requires Win10 2004+); use ExAllocatePoolWithTag(NonPagedPoolNx)!"
    }

    $umdImports = cmd /c "call `"$VcVars`" >nul && dumpbin /imports `"$UmdDst`"" | Out-String
    if ($umdImports -match "VCRUNTIME140|MSVCP140") {
        throw "MULTI-OS COMPAT FAIL: viogpu3d_umd.dll depends on VCRUNTIME140/MSVCP140 (breaks clean Windows installs without VC++ Redistributable)!"
    }

    $umdExports = cmd /c "call `"$VcVars`" >nul && dumpbin /exports `"$UmdDst`"" | Out-String
    foreach ($sym in @("OpenAdapter10_2", "OpenAdapter12", "OpenAdapter", "vk_icdNegotiateLoaderICDInterfaceVersion", "vk_icdGetInstanceProcAddr")) {
        if ($umdExports -notmatch "(?m)\b$sym\b") {
            throw "viogpu3d_umd.dll missing required export: $sym"
        }
    }

    $umd32Headers = cmd /c "call `"$VcVars`" >nul && dumpbin /headers `"$Umd32Dst`"" | Out-String
    if ($umd32Headers -notmatch "machine \(x86\)") {
        throw "viogpu3d_umd32.dll is NOT an x86 (32-bit WoW64) PE binary!"
    }

    $umd32Imports = cmd /c "call `"$VcVars`" >nul && dumpbin /imports `"$Umd32Dst`"" | Out-String
    if ($umd32Imports -match "VCRUNTIME140|MSVCP140") {
        throw "MULTI-OS COMPAT FAIL: viogpu3d_umd32.dll depends on VCRUNTIME140/MSVCP140!"
    }

    $umd32Exports = cmd /c "call `"$VcVars`" >nul && dumpbin /exports `"$Umd32Dst`"" | Out-String
    foreach ($sym in @("OpenAdapter10_2", "OpenAdapter12", "OpenAdapter", "vk_icdNegotiateLoaderICDInterfaceVersion", "vk_icdGetInstanceProcAddr")) {
        if ($umd32Exports -notmatch "(?m)\s+$sym(\s|$)") {
            throw "viogpu3d_umd32.dll missing required undecorated x86 export: $sym"
        }
    }

    Write-Host "PASS: Built and audited all driver binaries into $DistDir" -ForegroundColor Green
}
finally {
    Pop-Location
}
