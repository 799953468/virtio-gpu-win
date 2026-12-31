<#
.SYNOPSIS
    Installs, tests, or uninstalls the test-signed VirtIO-GPU 3D Rust driver on a local Windows VM.
.DESCRIPTION
    Must be run from an Administrator PowerShell prompt.
    Step 1 (once, requires reboot): .\scripts\install-local-test.ps1 -Prepare
    Step 2 (after reboot):          .\scripts\install-local-test.ps1 -Install -EnableRdpAccel
    Emergency WARP fallback:        .\scripts\install-local-test.ps1 -SafeRdp
    Rollback if needed:             .\scripts\install-local-test.ps1 -Uninstall

    Built-in RDP Safety Net:
      1. Backs up the currently healthy driver package to C:\ProgramData\viogpu3d\last-good-driver\.
      2. Installs the Viogpu3dRdpGuard SYSTEM scheduled task (auto-switches RDP to WARP or rolls
         back if dwm.exe / WUDFHost.exe crashes repeatedly at runtime or boot).
      3. Keeps RDP safely on Microsoft WARP (bEnumerateHWBeforeSW=0, EnableCrossAdapter=0) while
         swapping the driver and running Session-0 D3D11/3D/HLSL pre-flight tests; automatically
         rolls back to last-good-driver if any pre-flight test fails before RDP ever touches the
         new build.
      4. Arms an 18-second post-activation deadman check after enabling -EnableRdpAccel.
#>
[CmdletBinding()]
param(
    [switch]$Prepare,
    [switch]$Install,
    [switch]$EnableRdpAccel,
    [switch]$SafeRdp,
    [switch]$SkipPreflight,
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
$GuardScript = Join-Path $PSScriptRoot "rdp-guard.ps1"
$StateDir = "C:\ProgramData\viogpu3d"
$LastGoodDir = Join-Path $StateDir "last-good-driver"
$SvcRegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d"
$TsPolRegPath = "HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services"

function Repair-OrphanedViogpuService {
    param(
        [string]$ServiceName = "viogpu3d",
        [string]$SvcPath = $SvcRegPath
    )

    $null = & sc.exe qc $ServiceName 2>&1
    $qcCode = $LASTEXITCODE

    $regExists = Test-Path $SvcPath
    $regValid = $false
    if ($regExists) {
        $svcProps = Get-ItemProperty -Path $SvcPath -ErrorAction SilentlyContinue
        $hasImagePath = ($null -ne $svcProps) -and ($svcProps.PSObject.Properties.Name -contains "ImagePath") -and (-not [string]::IsNullOrWhiteSpace($svcProps.ImagePath))
        $hasType = ($null -ne $svcProps) -and ($svcProps.PSObject.Properties.Name -contains "Type")
        if ($hasImagePath -and $hasType) {
            $regValid = $true
        }
    }

    if ($qcCode -eq 1060) {
        if ($regExists -and (-not $regValid)) {
            Write-Host "  Removing stray registry key at $SvcPath..." -ForegroundColor Yellow
            Remove-Item -Path $SvcPath -Recurse -Force
        }
        return
    }

    if ($qcCode -ne 0 -or (-not $regValid)) {
        Write-Host "  Detected stale/broken SCM service '$ServiceName' (sc qc=$qcCode, regValid=$regValid); purging via sc.exe delete..." -ForegroundColor Yellow
        if (-not (Test-Path $SvcPath)) {
            # Ensure registry key exists so services.exe RDeleteService can write DeleteFlag and release its in-memory SERVICE_RECORD.
            New-Item -Path $SvcPath -Force | Out-Null
        }
        $delOut = & sc.exe delete $ServiceName 2>&1 | Out-String
        $delCode = $LASTEXITCODE
        Write-Host ("  sc delete exit={0}: {1}" -f $delCode, $delOut.Trim()) -ForegroundColor DarkGray
        Start-Sleep -Milliseconds 500

        if (Test-Path $SvcPath) {
            Remove-Item -Path $SvcPath -Recurse -Force -ErrorAction SilentlyContinue
        }

        $null = & sc.exe qc $ServiceName 2>&1
        $afterCode = $LASTEXITCODE
        if ($afterCode -ne 1060) {
            throw "Windows SCM still retains a stale in-memory record for '$ServiceName' (sc qc=$afterCode). Please REBOOT Windows once so services.exe flushes the deleted service, then re-run -Install."
        }
        Write-Host "  Stale SCM service record for '$ServiceName' purged cleanly." -ForegroundColor Green
    }
}

function Get-RecentDwmCrashCount {
    param([datetime]$Since)
    $count = 0
    try {
        $ev = Get-WinEvent -FilterHashtable @{
            LogName      = "Application"
            ProviderName = "Dwminit"
            Id           = 0
            StartTime    = $Since
        } -MaxEvents 10 -ErrorAction SilentlyContinue
        if ($ev) { $count += @($ev).Count }
    } catch {}
    try {
        $ev2 = Get-WinEvent -FilterHashtable @{
            LogName      = "Application"
            ProviderName = "Application Error"
            Id           = 1000
            StartTime    = $Since
        } -MaxEvents 15 -ErrorAction SilentlyContinue
        foreach ($e in $ev2) {
            $app = if ($e.Properties.Count -ge 1) { [string]$e.Properties[0].Value } else { "" }
            if ($app -ieq "dwm.exe" -or $app -ieq "WUDFHost.exe") {
                $count++
            }
        }
    } catch {}
    return $count
}

function Save-LastGoodDriverBackup {
    param([string]$SourceDir)

    if (-not (Test-Path (Join-Path $SourceDir "viogpu3d.inf"))) {
        return
    }
    if (-not (Test-Path $StateDir)) {
        New-Item -Path $StateDir -ItemType Directory -Force | Out-Null
    }
    if (Test-Path $LastGoodDir) {
        Remove-Item -Path $LastGoodDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    New-Item -Path $LastGoodDir -ItemType Directory -Force | Out-Null
    Copy-Item -Path (Join-Path $SourceDir "*") -Destination $LastGoodDir -Recurse -Force
    Write-Host "  Saved verified last-known-good driver backup -> $LastGoodDir" -ForegroundColor DarkGreen
}

function Try-BackupCurrentlyRunningDriver {
    $gpu = Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } | Select-Object -First 1
    if ($null -eq $gpu -or $gpu.Status -ne "OK" -or $gpu.FriendlyName -notmatch "VirtIO-GPU 3D") {
        return
    }
    $initErr = 0
    if (Test-Path $SvcRegPath) {
        $sp = Get-ItemProperty -Path $SvcRegPath -ErrorAction SilentlyContinue
        if ($null -ne $sp -and $sp.PSObject.Properties.Name -contains "DiagInitErr") {
            $initErr = [int]$sp.DiagInitErr
        }
    }
    if ($initErr -ne 0) {
        Write-Host "  Skipping backup of current driver (DiagInitErr=$initErr)." -ForegroundColor DarkYellow
        return
    }
    if ((Get-RecentDwmCrashCount -Since (Get-Date).AddMinutes(-2)) -gt 0) {
        Write-Host "  Skipping backup of current driver (recent DWM/WUDFHost crashes detected)." -ForegroundColor DarkYellow
        return
    }

    # Locate active DriverStore folder for viogpu3d.inf from Display class key.
    $classKey = "HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"
    foreach ($sub in (Get-ChildItem $classKey -ErrorAction SilentlyContinue)) {
        $p = Get-ItemProperty $sub.PSPath -ErrorAction SilentlyContinue
        if ($null -ne $p -and $p.DriverDesc -like "*VirtIO-GPU 3D*" -and $p.UserModeDriverName) {
            $umdPath = @($p.UserModeDriverName)[0]
            if ($umdPath -and (Test-Path $umdPath)) {
                $storeDir = Split-Path -Parent $umdPath
                Save-LastGoodDriverBackup -SourceDir $storeDir
                return
            }
        }
    }
}

function Invoke-Session0Preflight {
    <#
      Runs viogpu-ctl info / test-3d / test-d3d11 / test-render in Session 0 (NT AUTHORITY\SYSTEM)
      via a one-shot Scheduled Task so DXGI always enumerates the real VEN_1AF4&DEV_1050 adapter
      even while the active RDP session remains safely pinned on Microsoft WARP (bEnumerateHWBeforeSW=0).
    #>
    param([string]$CtlExePath)

    if (-not (Test-Path $StateDir)) {
        New-Item -Path $StateDir -ItemType Directory -Force | Out-Null
    }
    $pfScript = Join-Path $StateDir "preflight-run.ps1"
    $pfLog = Join-Path $StateDir "preflight-last.log"
    $pfExitFile = Join-Path $StateDir "preflight-exit.txt"
    Remove-Item -Path $pfLog, $pfExitFile -Force -ErrorAction SilentlyContinue

    $runnerBody = @"
`$ErrorActionPreference = 'Continue'
`$exitCode = 0
`$ctl = '$CtlExePath'
`$cmds = @('info', 'test-3d', 'test-d3d11', 'test-render', 'test-d3d12')
foreach (`$c in `$cmds) {
    Add-Content -Path '$pfLog' -Value "=== viogpu-ctl `$c ==="
    `$out = & `$ctl `$c 2>&1 | Out-String
    Add-Content -Path '$pfLog' -Value `$out
    if (`$LASTEXITCODE -ne 0) {
        Add-Content -Path '$pfLog' -Value "FAILED: viogpu-ctl `$c exited with `$LASTEXITCODE"
        `$exitCode = `$LASTEXITCODE
        break
    }
}
Set-Content -Path '$pfExitFile' -Value "`$exitCode" -Encoding Ascii
"@
    Set-Content -Path $pfScript -Value $runnerBody -Encoding UTF8

    $pfTask = "Viogpu3dPreflightOnce"
    $action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$pfScript`""
    $principal = New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\SYSTEM" -LogonType ServiceAccount -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 2)

    Register-ScheduledTask -TaskName $pfTask -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    try {
        Start-ScheduledTask -TaskName $pfTask
        $deadline = (Get-Date).AddSeconds(45)
        while (-not (Test-Path $pfExitFile)) {
            if ((Get-Date) -gt $deadline) {
                Stop-ScheduledTask -TaskName $pfTask -ErrorAction SilentlyContinue
                Write-Host "FAIL: Session-0 pre-flight timed out after 45s." -ForegroundColor Red
                if (Test-Path $pfLog) { Get-Content -Path $pfLog }
                return $false
            }
            Start-Sleep -Milliseconds 400
        }
        if (Test-Path $pfLog) {
            Get-Content -Path $pfLog
        }
        $codeStr = (Get-Content -Path $pfExitFile -Raw).Trim()
        return ($codeStr -eq "0")
    } finally {
        Unregister-ScheduledTask -TaskName $pfTask -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item -Path $pfScript -Force -ErrorAction SilentlyContinue
    }
}

function Invoke-RollbackToLastGood {
    param([string]$Reason)

    Write-Host "`n!!! PRE-FLIGHT FAILED: $Reason" -ForegroundColor Red
    Write-Host "!!! Keeping RDP safely on Microsoft WARP (bEnumerateHWBeforeSW=0, EnableCrossAdapter=0)..." -ForegroundColor Yellow
    if (-not (Test-Path $TsPolRegPath)) {
        New-Item -Path $TsPolRegPath -Force | Out-Null
    }
    Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 0 -ErrorAction SilentlyContinue
    if (Test-Path $SvcRegPath) {
        Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 0 -ErrorAction SilentlyContinue
    }

    $backupInf = Join-Path $LastGoodDir "viogpu3d.inf"
    if (Test-Path $backupInf) {
        Write-Host "!!! Auto-rolling back to verified last-known-good package ($backupInf)..." -ForegroundColor Yellow
        & pnputil /add-driver "$backupInf" /install
        if ($LASTEXITCODE -eq 0 -or $LASTEXITCODE -eq 3010) {
            Write-Host "!!! Rollback succeeded. RDP remains safe on WARP." -ForegroundColor Green
        }
    } else {
        Write-Host "!!! No previous last-known-good backup found; leaving RDP pinned to WARP safe mode." -ForegroundColor Yellow
    }
    throw "Aborted driver activation because pre-flight failed: $Reason (RDP kept safe on WARP)."
}

if ($SafeRdp) {
    if (Test-Path $GuardScript) {
        & $GuardScript -ForceFallback
    } else {
        New-Item -Path $TsPolRegPath -Force | Out-Null
        Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 0
        if (Test-Path $SvcRegPath) {
            Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 0
        }
        Write-Host "RDP switched to Microsoft WARP safe mode." -ForegroundColor Green
    }
    exit 0
}

if (-not ($Prepare -or $Install -or $Uninstall)) {
    Write-Host "Usage:" -ForegroundColor Yellow
    Write-Host "  1. .\scripts\install-local-test.ps1 -Prepare                   # Trust WDK test cert + enable testsigning (then reboot)"
    Write-Host "  2. .\scripts\install-local-test.ps1 -Install -EnableRdpAccel   # Safe transactional install with RDP failsafe guard"
    Write-Host "  3. .\scripts\install-local-test.ps1 -SafeRdp                   # Emergency switch of RDP back to WARP software rendering"
    Write-Host "  4. .\scripts\install-local-test.ps1 -Uninstall                 # Remove viogpu3d driver package and restore BasicDisplay"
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
    Write-Host "  .\scripts\install-local-test.ps1 -Install -EnableRdpAccel" -ForegroundColor Yellow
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

    Write-Host "[0/5] Backing up healthy driver (if active) & installing Viogpu3dRdpGuard failsafe..." -ForegroundColor Cyan
    Try-BackupCurrentlyRunningDriver
    if (Test-Path $GuardScript) {
        & $GuardScript -InstallGuard
    }

    Write-Host "`n[1/5] Purging older viogpu3d.inf packages while keeping RDP safely on WARP..." -ForegroundColor Cyan
    $preserveCrossAdapter = $false
    if (Test-Path $SvcRegPath) {
        $svcProps = Get-ItemProperty -Path $SvcRegPath -ErrorAction SilentlyContinue
        if ($null -ne $svcProps -and $svcProps.PSObject.Properties.Name -contains "EnableCrossAdapter" -and $svcProps.EnableCrossAdapter -eq 1) {
            $preserveCrossAdapter = $true
        }
    }
    $wantRdpAccel = ($EnableRdpAccel -or $preserveCrossAdapter)

    # Pin RDP to Microsoft WARP BEFORE swapping the driver so a broken build never kills RDP mid-install.
    New-Item -Path $TsPolRegPath -Force | Out-Null
    Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 0 -ErrorAction SilentlyContinue
    if (Test-Path $SvcRegPath) {
        Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 0 -ErrorAction SilentlyContinue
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

    Repair-OrphanedViogpuService -ServiceName "viogpu3d" -SvcPath $SvcRegPath

    Write-Host "`n[2/5] Installing latest viogpu3d.inf via pnputil..." -ForegroundColor Cyan
    pnputil /add-driver "$InfPath" /install
    $pnpExit = $LASTEXITCODE
    if ($pnpExit -ne 0 -and $pnpExit -ne 3010) {
        throw "pnputil /add-driver failed with exit code $pnpExit. Check C:\Windows\INF\setupapi.dev.log for details."
    }

    # Ensure offline/unplugged staging works cleanly (e.g., when temporarily booted on BasicDisplay to recover).
    $gpuDev = Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } | Select-Object -First 1
    $gpuPresentOnline = ($null -ne $gpuDev) -and ($gpuDev.Status -eq "OK") -and ($gpuDev.FriendlyName -match "VirtIO-GPU 3D")
    if (-not $gpuPresentOnline) {
        Write-Host "`n[OFFLINE STAGING] VirtIO-GPU PCI device (VEN_1AF4&DEV_1050) is not currently attached/online." -ForegroundColor Yellow
        Write-Host "  Driver package has been staged in Windows DriverStore and Viogpu3dRdpGuard is armed for next boot." -ForegroundColor Green
        if ($wantRdpAccel) {
            if (-not (Test-Path $SvcRegPath)) { New-Item -Path $SvcRegPath -Force | Out-Null }
            Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 1
            Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardTripped" -Type DWord -Value 0 -ErrorAction SilentlyContinue
            Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 1
            Set-ItemProperty -Path $TsPolRegPath -Name "fEnableWddmDriver" -Type DWord -Value 1
            Write-Host "  EnableCrossAdapter=1 & bEnumerateHWBeforeSW=1 configured (auto-reverts to WARP on boot if DWM crashes)." -ForegroundColor Cyan
        }
        Write-Host "  Switch QEMU display back to virtio-vga-gl and boot normally." -ForegroundColor Green
        exit 0
    }

    Write-Host "`n[3/5] Checking VirtIO-GPU PnP device status & Ring 0 boot telemetry..." -ForegroundColor Cyan
    Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" } |
        Format-Table Status, Problem, FriendlyName, InstanceId -AutoSize
    Get-ItemProperty $SvcRegPath -ErrorAction SilentlyContinue |
        Select-Object DiagStage, DiagBarMask, DiagInitErr, DiagFeatLo, DiagFeatHi, DiagCaps, DiagQai |
        Format-List

    Write-Host "`n[4/5] Running Session-0 D3D11/3D/HLSL pre-flight gate BEFORE enabling RDP 3D..." -ForegroundColor Cyan
    $preflightStart = Get-Date
    if (-not $SkipPreflight) {
        $pfOk = Invoke-Session0Preflight -CtlExePath $CtlPath
        if (-not $pfOk) {
            Invoke-RollbackToLastGood -Reason "Session-0 viogpu-ctl pre-flight (info/test-3d/test-d3d11/test-render/test-d3d12) failed"
        }
        Start-Sleep -Seconds 2
        $dwmErrs = Get-RecentDwmCrashCount -Since $preflightStart
        if ($dwmErrs -gt 0) {
            Invoke-RollbackToLastGood -Reason "$dwmErrs DWM/WUDFHost crash(es) detected during pre-flight"
        }
        Write-Host "PASS: Session-0 pre-flight succeeded with 0 DWM/WUDFHost crashes!" -ForegroundColor Green
    } else {
        Write-Host "  Skipped pre-flight (-SkipPreflight)." -ForegroundColor Yellow
    }

    Write-Host "`n[5/5] Finalizing RDP 3D acceleration & updating last-known-good backup..." -ForegroundColor Cyan
    if ($wantRdpAccel) {
        if (-not (Test-Path $SvcRegPath)) { New-Item -Path $SvcRegPath -Force | Out-Null }
        Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 1
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardTripped" -Type DWord -Value 0 -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 1
        Set-ItemProperty -Path $TsPolRegPath -Name "fEnableWddmDriver" -Type DWord -Value 1

        # Arm detached 18-second post-activation deadman check BEFORE restarting the display adapter.
        $installedGuard = Join-Path $StateDir "rdp-guard.ps1"
        if (Test-Path $installedGuard) {
            $ticks = [DateTime]::UtcNow.Ticks
            Start-Process -FilePath "powershell.exe" -WindowStyle Hidden -ArgumentList @(
                "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                "-File", $installedGuard, "-Mode", "PostEnableCheck", "-SinceTicks", "$ticks"
            ) | Out-Null
            Write-Host "  Armed 18-second post-enable RDP deadman guard (auto-reverts to WARP if DWM crashes)." -ForegroundColor DarkCyan
        }

        Write-Host "  Enabling EnableCrossAdapter=1 and restarting VirtIO-GPU adapter..." -ForegroundColor Cyan
        pnputil /restart-device "$($gpuDev.InstanceId)" | Out-Null
        Start-Sleep -Seconds 3

        $postErrs = Get-RecentDwmCrashCount -Since $preflightStart
        if ($postErrs -gt 0) {
            Write-Host "  WARNING: $postErrs DWM/WUDFHost crash(es) detected after enabling RDP 3D; Viogpu3dRdpGuard will switch RDP to WARP." -ForegroundColor Red
            exit 1
        }
    }

    # Verified healthy! Save this build as the new last-known-good rollback snapshot.
    Save-LastGoodDriverBackup -SourceDir $DistDir
    Write-Host "`nALL CHECKS PASSED: VirtIO-GPU 3D driver active and protected by Viogpu3dRdpGuard." -ForegroundColor Green
    exit 0
}

if ($Uninstall) {
    Write-Host "Switching RDP to WARP safe mode and removing installed viogpu3d.inf packages..." -ForegroundColor Cyan
    New-Item -Path $TsPolRegPath -Force | Out-Null
    Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 0 -ErrorAction SilentlyContinue
    if (Test-Path $GuardScript) {
        & $GuardScript -UninstallGuard
    }
    $enumOut = pnputil /enum-drivers | Out-String
    $blocks = $enumOut -split "\r?\n\r?\n"
    foreach ($blk in $blocks) {
        if ($blk -match "viogpu3d\.inf" -and $blk -match "(oem\d+\.inf)") {
            $oem = $Matches[1]
            Write-Host "Removing $oem..." -ForegroundColor Yellow
            pnputil /delete-driver $oem /uninstall /force
        }
    }
    Repair-OrphanedViogpuService -ServiceName "viogpu3d" -SvcPath $SvcRegPath
    pnputil /scan-devices
    Get-PnpDevice -Class Display | Format-Table Status, FriendlyName, InstanceId -AutoSize
}
