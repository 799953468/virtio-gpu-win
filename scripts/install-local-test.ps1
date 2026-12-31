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
    [switch]$EnableRdpAccel,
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

function Repair-OrphanedViogpuService {
    param(
        [string]$ServiceName = "viogpu3d",
        [string]$SvcRegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d"
    )

    $null = & sc.exe qc $ServiceName 2>&1
    $qcCode = $LASTEXITCODE

    $regExists = Test-Path $SvcRegPath
    $regValid = $false
    if ($regExists) {
        $svcProps = Get-ItemProperty -Path $SvcRegPath -ErrorAction SilentlyContinue
        $hasImagePath = ($null -ne $svcProps) -and ($svcProps.PSObject.Properties.Name -contains "ImagePath") -and (-not [string]::IsNullOrWhiteSpace($svcProps.ImagePath))
        $hasType = ($null -ne $svcProps) -and ($svcProps.PSObject.Properties.Name -contains "Type")
        if ($hasImagePath -and $hasType) {
            $regValid = $true
        }
    }

    if ($qcCode -eq 1060) {
        if ($regExists -and (-not $regValid)) {
            Write-Host "  Removing stray registry key at $SvcRegPath..." -ForegroundColor Yellow
            Remove-Item -Path $SvcRegPath -Recurse -Force
        }
        return
    }

    if ($qcCode -ne 0 -or (-not $regValid)) {
        Write-Host "  Detected stale/broken SCM service '$ServiceName' (sc qc=$qcCode, regValid=$regValid); purging via sc.exe delete..." -ForegroundColor Yellow
        if (-not (Test-Path $SvcRegPath)) {
            # Ensure registry key exists so services.exe RDeleteService can write DeleteFlag and release its in-memory SERVICE_RECORD.
            New-Item -Path $SvcRegPath -Force | Out-Null
        }
        $delOut = & sc.exe delete $ServiceName 2>&1 | Out-String
        $delCode = $LASTEXITCODE
        Write-Host ("  sc delete exit={0}: {1}" -f $delCode, $delOut.Trim()) -ForegroundColor DarkGray
        Start-Sleep -Milliseconds 500

        if (Test-Path $SvcRegPath) {
            Remove-Item -Path $SvcRegPath -Recurse -Force -ErrorAction SilentlyContinue
        }

        $null = & sc.exe qc $ServiceName 2>&1
        $afterCode = $LASTEXITCODE
        if ($afterCode -ne 1060) {
            throw "Windows SCM still retains a stale in-memory record for '$ServiceName' (sc qc=$afterCode). Please REBOOT Windows once so services.exe flushes the deleted service, then re-run -Install."
        }
        Write-Host "  Stale SCM service record for '$ServiceName' purged cleanly." -ForegroundColor Green
    }
}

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

    Write-Host "[1/4] Purging any older viogpu3d.inf packages and stale service stubs..." -ForegroundColor Cyan
    $svcRegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d"
    $preserveCrossAdapter = $false
    if (Test-Path $svcRegPath) {
        $svcProps = Get-ItemProperty -Path $svcRegPath -ErrorAction SilentlyContinue
        if ($null -ne $svcProps -and $svcProps.PSObject.Properties.Name -contains "EnableCrossAdapter" -and $svcProps.EnableCrossAdapter -eq 1) {
            $preserveCrossAdapter = $true
        }
    }

    $enumOut = pnputil /enum-drivers | Out-String
    $blocks = $enumOut -split "\r?\n\r?\n"
    foreach ($blk in $blocks) {
        if ($blk -match "viogpu3d\.inf" -and $blk -match "(oem\d+\.inf)") {
            $oldOem = $Matches[1]
            Write-Host "  Removing previous package $oldOem..." -ForegroundColor Yellow
            pnputil /delete-driver $oldOem /uninstall /force | Out-Null
        }
    }

    Repair-OrphanedViogpuService -ServiceName "viogpu3d" -SvcRegPath $svcRegPath

    Write-Host "`n[2/4] Installing latest viogpu3d.inf via pnputil..." -ForegroundColor Cyan
    pnputil /add-driver "$InfPath" /install
    $pnpExit = $LASTEXITCODE
    if ($pnpExit -ne 0 -and $pnpExit -ne 3010) {
        throw "pnputil /add-driver failed with exit code $pnpExit. Check C:\Windows\INF\setupapi.dev.log for details."
    }

    $gpuDev = Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } | Select-Object -First 1
    if ($null -eq $gpuDev -or $gpuDev.FriendlyName -notmatch "VirtIO-GPU 3D") {
        $boundName = if ($null -ne $gpuDev) { $gpuDev.FriendlyName } else { "<not found>" }
        throw "VirtIO-GPU device did not bind to viogpu3d (currently bound to: $boundName). Check C:\Windows\INF\setupapi.dev.log."
    }

    if ($EnableRdpAccel -or $preserveCrossAdapter) {
        if (Test-Path $svcRegPath) {
            $curProps = Get-ItemProperty -Path $svcRegPath -ErrorAction SilentlyContinue
            $alreadyEnabled = ($null -ne $curProps) -and ($curProps.PSObject.Properties.Name -contains "EnableCrossAdapter") -and ($curProps.EnableCrossAdapter -eq 1)
            Write-Host "`n[2.5/4] Ensuring RDP Hardware 3D Acceleration (EnableCrossAdapter=1)..." -ForegroundColor Cyan
            Set-ItemProperty -Path $svcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 1
            if ($EnableRdpAccel) {
                New-Item -Path "HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services" -Force | Out-Null
                Set-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services" -Name "bEnumerateHWBeforeSW" -Type DWord -Value 1
                Set-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services" -Name "fEnableWddmDriver" -Type DWord -Value 1
            }
            if (-not $alreadyEnabled) {
                Write-Host "  EnableCrossAdapter changed 0 -> 1; restarting display adapter (reconnect RDP if screen goes black)..." -ForegroundColor Yellow
                pnputil /restart-device "$($gpuDev.InstanceId)" | Out-Null
                Start-Sleep -Seconds 2
            }
        }
    }

    Write-Host "`n[3/4] Checking VirtIO-GPU PnP device status & Ring 0 boot telemetry..." -ForegroundColor Cyan
    Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } |
        Format-Table Status, Problem, FriendlyName, InstanceId -AutoSize
    Get-ItemProperty $svcRegPath -ErrorAction SilentlyContinue |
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
    $svcRegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d"
    Repair-OrphanedViogpuService -ServiceName "viogpu3d" -SvcRegPath $svcRegPath
    pnputil /scan-devices
    Get-PnpDevice -Class Display | Format-Table Status, FriendlyName, InstanceId -AutoSize
}
