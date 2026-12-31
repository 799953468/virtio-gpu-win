<#
.SYNOPSIS
    Self-healing RDP display failsafe watchdog for VirtIO-GPU 3D (viogpu3d).
.DESCRIPTION
    Protects Remote Desktop (RDP) sessions from permanent black screens if a driver update
    or runtime failure causes repeated dwm.exe / WUDFHost.exe crashes or Display TDR storms.

    Stage 1 (RDP WARP Fallback):
      Clears bEnumerateHWBeforeSW=0 and EnableCrossAdapter=0, then restarts Microsoft Remote
      Display Adapter (RdpIdd) and VirtIO-GPU so RDP immediately switches back to Microsoft
      WARP CPU rendering without requiring a reboot or QEMU hardware change.

    Stage 2 (Last-Known-Good Rollback / Safe Disable):
      If dwm.exe continues crashing even after Stage 1 disabled RDP hardware acceleration,
      automatically rolls back to C:\ProgramData\viogpu3d\last-good-driver\viogpu3d.inf (if
      backed up and distinct from the broken build) or disables PCI\VEN_1AF4&DEV_1050 so RDP
      and BasicDisplay remain reachable.

    Usage (Administrator PowerShell):
      .\scripts\rdp-guard.ps1 -InstallGuard
      .\scripts\rdp-guard.ps1 -Status
      .\scripts\rdp-guard.ps1 -ForceFallback
      .\scripts\rdp-guard.ps1 -UninstallGuard
#>
[CmdletBinding()]
param(
    [switch]$InstallGuard,
    [switch]$UninstallGuard,
    [switch]$ForceFallback,
    [switch]$Status,
    [ValidateSet("Event", "Boot", "PostEnableCheck")]
    [string]$Mode = "",
    [long]$SinceTicks = 0
)

$ErrorActionPreference = "Continue"

$TaskName = "Viogpu3dRdpGuard"
$StateDir = "C:\ProgramData\viogpu3d"
$InstalledScript = Join-Path $StateDir "rdp-guard.ps1"
$LogPath = Join-Path $StateDir "rdp-guard.log"
$LastGoodDir = Join-Path $StateDir "last-good-driver"
$SvcRegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d"
$TsPolRegPath = "HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services"

function Write-GuardLog {
    param([string]$Message)
    try {
        if (-not (Test-Path $StateDir)) {
            New-Item -Path $StateDir -ItemType Directory -Force | Out-Null
        }
        $ts = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        Add-Content -Path $LogPath -Value "[$ts] $Message" -Encoding UTF8 -ErrorAction SilentlyContinue
        # Cap log size at ~128 KiB so it never grows unbounded.
        $fi = Get-Item -Path $LogPath -ErrorAction SilentlyContinue
        if ($null -ne $fi -and $fi.Length -gt 131072) {
            $tail = Get-Content -Path $LogPath -Tail 200 -ErrorAction SilentlyContinue
            Set-Content -Path $LogPath -Value $tail -Encoding UTF8 -ErrorAction SilentlyContinue
        }
    } catch {}
}

function Test-IsAdmin {
    return ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator
    )
}

function Get-RegDword {
    param([string]$Path, [string]$Name, [int]$Default = 0)
    try {
        if (-not (Test-Path $Path)) { return $Default }
        $p = Get-ItemProperty -Path $Path -Name $Name -ErrorAction SilentlyContinue
        if ($null -eq $p) { return $Default }
        return [int]$p.$Name
    } catch {
        return $Default
    }
}

function Get-RegString {
    param([string]$Path, [string]$Name, [string]$Default = "")
    try {
        if (-not (Test-Path $Path)) { return $Default }
        $p = Get-ItemProperty -Path $Path -Name $Name -ErrorAction SilentlyContinue
        if ($null -eq $p) { return $Default }
        return [string]$p.$Name
    } catch {
        return $Default
    }
}

function Get-BootId {
    try {
        $os = Get-CimInstance -ClassName Win32_OperatingSystem -ErrorAction SilentlyContinue
        if ($null -ne $os -and $null -ne $os.LastBootUpTime) {
            return $os.LastBootUpTime.ToUniversalTime().ToString("yyyyMMddHHmmss")
        }
    } catch {}
    return "unknown"
}

function Get-RecentDisplayFailures {
    param([datetime]$Since)

    $dwmInitCrashes = 0
    $appDwmCrashes = 0
    $wudfCrashes = 0
    $tdrEvents = 0
    $details = @()

    try {
        $dwmInit = Get-WinEvent -FilterHashtable @{
            LogName      = "Application"
            ProviderName = "Dwminit"
            Id           = 0
            StartTime    = $Since
        } -MaxEvents 20 -ErrorAction SilentlyContinue
        foreach ($e in $dwmInit) {
            $dwmInitCrashes++
            $code = if ($e.Properties.Count -ge 1) { [string]$e.Properties[0].Value } else { "?" }
            $dev = if ($e.Properties.Count -ge 3) { [string]$e.Properties[2].Value } else { "?" }
            $details += "Dwminit($code, $dev)"
        }
    } catch {}

    try {
        $appErrs = Get-WinEvent -FilterHashtable @{
            LogName      = "Application"
            ProviderName = "Application Error"
            Id           = 1000
            StartTime    = $Since
        } -MaxEvents 30 -ErrorAction SilentlyContinue
        foreach ($e in $appErrs) {
            $appName = if ($e.Properties.Count -ge 1) { [string]$e.Properties[0].Value } else { "" }
            $modName = if ($e.Properties.Count -ge 4) { [string]$e.Properties[3].Value } else { "" }
            $excCode = if ($e.Properties.Count -ge 7) { [string]$e.Properties[6].Value } else { "" }
            if ($appName -ieq "dwm.exe") {
                $appDwmCrashes++
                $details += "AppErr(dwm.exe/$modName/$excCode)"
            } elseif ($appName -ieq "WUDFHost.exe") {
                $wudfCrashes++
                $details += "AppErr(WUDFHost.exe/$modName/$excCode)"
            }
        }
    } catch {}
    $dwmCrashes = [Math]::Max($dwmInitCrashes, $appDwmCrashes)

    try {
        $tdrs = Get-WinEvent -FilterHashtable @{
            LogName      = "System"
            ProviderName = "Display"
            Id           = 4101
            StartTime    = $Since
        } -MaxEvents 20 -ErrorAction SilentlyContinue
        foreach ($e in $tdrs) {
            $tdrEvents++
        }
    } catch {}

    return [pscustomobject]@{
        DwmCrashes  = $dwmCrashes
        WudfCrashes = $wudfCrashes
        TdrEvents   = $tdrEvents
        Details     = ($details -join "; ")
    }
}

function Restart-RdpAndVirtioDisplay {
    # Restart VirtIO-GPU first so viogpu3d.sys re-reads EnableCrossAdapter=0 in ddi_start_device,
    # then restart Microsoft Remote Display Adapter (RdpIdd) so active RDP sessions switch to WARP.
    try {
        $virtioDevs = Get-PnpDevice -Class Display -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" -and $_.Status -eq "OK" }
        foreach ($d in $virtioDevs) {
            Write-GuardLog "Restarting VirtIO-GPU device $($d.InstanceId)..."
            & pnputil /restart-device "$($d.InstanceId)" 2>&1 | Out-Null
        }
    } catch {}

    Start-Sleep -Seconds 1

    try {
        $rdpDevs = Get-PnpDevice -Class Display -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -match "RDPIDD_INDIRECTDISPLAY" -and $_.Status -eq "OK" }
        foreach ($d in $rdpDevs) {
            Write-GuardLog "Restarting RDP Indirect Display device $($d.InstanceId)..."
            & pnputil /restart-device "$($d.InstanceId)" 2>&1 | Out-Null
        }
    } catch {}
}

function Invoke-Stage1WarpFallback {
    param([string]$Reason)

    Write-GuardLog "STAGE 1 TRIPPED: $Reason"
    if (-not (Test-Path $TsPolRegPath)) {
        New-Item -Path $TsPolRegPath -Force | Out-Null
    }
    Set-ItemProperty -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Type DWord -Value 0 -ErrorAction SilentlyContinue

    if (Test-Path $SvcRegPath) {
        Set-ItemProperty -Path $SvcRegPath -Name "EnableCrossAdapter" -Type DWord -Value 0 -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardTripped" -Type DWord -Value 1 -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardTripTicks" -Type String -Value ([string]([DateTime]::UtcNow.Ticks)) -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardLastReason" -Type String -Value $Reason -ErrorAction SilentlyContinue
    }

    Restart-RdpAndVirtioDisplay
    Write-GuardLog "STAGE 1 COMPLETE: RDP switched to Microsoft WARP (bEnumerateHWBeforeSW=0, EnableCrossAdapter=0)."
}

function Get-ActiveVirtioUmdHash {
    try {
        $classKey = "HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"
        foreach ($sub in (Get-ChildItem $classKey -ErrorAction SilentlyContinue)) {
            $p = Get-ItemProperty $sub.PSPath -ErrorAction SilentlyContinue
            if ($null -ne $p -and $p.DriverDesc -like "*VirtIO-GPU 3D*" -and $p.UserModeDriverName) {
                $umdPath = @($p.UserModeDriverName)[0]
                if ($umdPath -and (Test-Path $umdPath)) {
                    return (Get-FileHash -Path $umdPath -Algorithm SHA256).Hash
                }
            }
        }
    } catch {}
    return ""
}

function Invoke-Stage2RollbackOrDisable {
    param([string]$Reason)

    $bootId = Get-BootId
    $prevStage2Boot = Get-RegString -Path $SvcRegPath -Name "RdpGuardStage2BootId" -Default ""
    if ($prevStage2Boot -eq $bootId) {
        Write-GuardLog "STAGE 2 already executed for boot $bootId; skipping to avoid loop."
        return
    }

    Write-GuardLog "STAGE 2 TRIPPED (boot=$bootId): $Reason"
    if (Test-Path $SvcRegPath) {
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardStage2BootId" -Type String -Value $bootId -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardTripped" -Type DWord -Value 2 -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $SvcRegPath -Name "RdpGuardLastReason" -Type String -Value $Reason -ErrorAction SilentlyContinue
    }

    $backupInf = Join-Path $LastGoodDir "viogpu3d.inf"
    $backupUmd = Join-Path $LastGoodDir "viogpu3d_umd.dll"
    $canRollback = $false
    if ((Test-Path $backupInf) -and (Test-Path $backupUmd)) {
        $backupHash = (Get-FileHash -Path $backupUmd -Algorithm SHA256).Hash
        $activeHash = Get-ActiveVirtioUmdHash
        if ([string]::IsNullOrEmpty($activeHash) -or ($backupHash -ne $activeHash)) {
            $canRollback = $true
        } else {
            Write-GuardLog "Last-good backup matches active UMD hash ($backupHash); disabling device instead of reinstalling identical binary."
        }
    }

    if ($canRollback) {
        Write-GuardLog "Rolling back to last-known-good driver package at $backupInf..."
        $out = & pnputil /add-driver "$backupInf" /install 2>&1 | Out-String
        Write-GuardLog ("Rollback pnputil exit={0}: {1}" -f $LASTEXITCODE, ($out -replace "\r?\n", " "))
        if ($LASTEXITCODE -eq 0 -or $LASTEXITCODE -eq 3010) {
            Restart-RdpAndVirtioDisplay
            Write-GuardLog "STAGE 2 COMPLETE: Rolled back to last-known-good driver (RDP remains on WARP until re-enabled)."
            return
        }
    }

    # Final safety net: disable VirtIO-GPU PCI device so BasicDisplay + WARP keep RDP reachable.
    $virtioDevs = Get-PnpDevice -Class Display -ErrorAction SilentlyContinue |
        Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" -and $_.Status -eq "OK" }
    foreach ($d in $virtioDevs) {
        Write-GuardLog "Disabling failing VirtIO-GPU device $($d.InstanceId) for safe RDP recovery..."
        & pnputil /disable-device "$($d.InstanceId)" 2>&1 | Out-Null
    }
    Restart-RdpAndVirtioDisplay
    Write-GuardLog "STAGE 2 COMPLETE: Disabled VirtIO-GPU device so RDP remains usable on BasicDisplay/WARP."
}

function Invoke-HealthCheck {
    param(
        [datetime]$WindowStart,
        [int]$Stage1CrashThreshold = 2
    )

    $ev = Get-RecentDisplayFailures -Since $WindowStart
    $totalCrashes = $ev.DwmCrashes + $ev.WudfCrashes
    if ($totalCrashes -eq 0 -and $ev.TdrEvents -lt 3) {
        return $false
    }

    $hwBeforeSw = Get-RegDword -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Default 0
    $crossAdapter = Get-RegDword -Path $SvcRegPath -Name "EnableCrossAdapter" -Default 0
    $tripped = Get-RegDword -Path $SvcRegPath -Name "RdpGuardTripped" -Default 0

    if (($totalCrashes -ge $Stage1CrashThreshold -or $ev.TdrEvents -ge 3) -and ($hwBeforeSw -ne 0 -or $crossAdapter -ne 0)) {
        Invoke-Stage1WarpFallback -Reason "dwm=$($ev.DwmCrashes) wudf=$($ev.WudfCrashes) tdr=$($ev.TdrEvents) [$($ev.Details)]"
        return $true
    }

    # If Stage 1 already turned off RDP HW accel, check whether NEW crashes keep happening afterwards.
    if ($tripped -ge 1) {
        $tripTicksStr = Get-RegString -Path $SvcRegPath -Name "RdpGuardTripTicks" -Default ""
        $tripTicks = 0L
        if ([long]::TryParse($tripTicksStr, [ref]$tripTicks) -and $tripTicks -gt 0) {
            # Give 8 seconds grace after Stage 1 restart and bound lookback to the last 120 seconds.
            $afterStage1 = ([DateTime]::new($tripTicks, [DateTimeKind]::Utc)).ToLocalTime().AddSeconds(8)
            $recentFloor = (Get-Date).AddSeconds(-120)
            $stage2Since = if ($afterStage1 -gt $recentFloor) { $afterStage1 } else { $recentFloor }
            if ($stage2Since -lt (Get-Date)) {
                $evAfter = Get-RecentDisplayFailures -Since $stage2Since
                if ($evAfter.DwmCrashes -ge 2) {
                    Invoke-Stage2RollbackOrDisable -Reason "Post-Stage1 DWM still crashing: dwm=$($evAfter.DwmCrashes) [$($evAfter.Details)]"
                    return $true
                }
            }
        }
    }

    return $false
}

function Install-GuardTask {
    if (-not (Test-IsAdmin)) {
        throw "Administrator privileges are required to install $TaskName."
    }
    if (-not (Test-Path $StateDir)) {
        New-Item -Path $StateDir -ItemType Directory -Force | Out-Null
    }
    if ($PSCommandPath -ne $InstalledScript) {
        Copy-Item -Path $PSCommandPath -Destination $InstalledScript -Force
    }

    $taskXml = @"
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Self-healing RDP display failsafe for VirtIO-GPU 3D (viogpu3d): automatically switches RDP back to Microsoft WARP or rolls back the driver if DWM/WUDFHost crashes repeatedly.</Description>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
    </BootTrigger>
    <EventTrigger>
      <Enabled>true</Enabled>
      <Subscription>&lt;QueryList&gt;&lt;Query Id="0" Path="Application"&gt;&lt;Select Path="Application"&gt;*[System[Provider[@Name='Dwminit'] and EventID=0]]&lt;/Select&gt;&lt;Select Path="Application"&gt;*[System[Provider[@Name='Application Error'] and EventID=1000] and EventData[Data[@Name='AppName']='dwm.exe' or Data[@Name='AppName']='WUDFHost.exe']]&lt;/Select&gt;&lt;/Query&gt;&lt;Query Id="1" Path="System"&gt;&lt;Select Path="System"&gt;*[System[Provider[@Name='Display'] and EventID=4101]]&lt;/Select&gt;&lt;/Query&gt;&lt;/QueryList&gt;</Subscription>
    </EventTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT2M</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>powershell.exe</Command>
      <Arguments>-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "$InstalledScript" -Mode Event</Arguments>
    </Exec>
  </Actions>
</Task>
"@

    $xmlTmp = Join-Path $StateDir "rdp-guard-task.xml"
    Set-Content -Path $xmlTmp -Value $taskXml -Encoding Unicode
    try {
        $out = & schtasks.exe /Create /TN $TaskName /XML $xmlTmp /F 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0) {
            throw "schtasks /Create failed (exit=$LASTEXITCODE): $out"
        }
    } finally {
        Remove-Item -Path $xmlTmp -Force -ErrorAction SilentlyContinue
    }
    Write-GuardLog "Installed/updated SYSTEM scheduled task '$TaskName' -> $InstalledScript"
    Write-Host "Installed RDP Failsafe Guard ('$TaskName') -> $InstalledScript" -ForegroundColor Green
}

if ($Status) {
    $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Write-Host "=== Viogpu3d RDP Failsafe Guard Status ===" -ForegroundColor Cyan
    Write-Host ("  Scheduled Task       : {0}" -f $(if ($task) { "$($task.TaskName) ($($task.State))" } else { "NOT INSTALLED" }))
    Write-Host ("  EnableCrossAdapter   : {0}" -f (Get-RegDword -Path $SvcRegPath -Name "EnableCrossAdapter" -Default 0))
    Write-Host ("  bEnumerateHWBeforeSW : {0}" -f (Get-RegDword -Path $TsPolRegPath -Name "bEnumerateHWBeforeSW" -Default 0))
    Write-Host ("  RdpGuardTripped      : {0}" -f (Get-RegDword -Path $SvcRegPath -Name "RdpGuardTripped" -Default 0))
    $lastReason = Get-RegString -Path $SvcRegPath -Name "RdpGuardLastReason" -Default ""
    if ($lastReason) {
        Write-Host ("  Last Trip Reason     : {0}" -f $lastReason)
    }
    $backupInf = Join-Path $LastGoodDir "viogpu3d.inf"
    if (Test-Path $backupInf) {
        $bi = Get-Item (Join-Path $LastGoodDir "viogpu3d_umd.dll") -ErrorAction SilentlyContinue
        Write-Host ("  Last-Good Backup     : Present ({0}, LastWrite={1})" -f $LastGoodDir, $(if ($bi) { $bi.LastWriteTime } else { "?" }))
    } else {
        Write-Host "  Last-Good Backup     : None yet (created automatically on next healthy -Install)"
    }
    if (Test-Path $LogPath) {
        Write-Host "`n--- Recent rdp-guard.log ---" -ForegroundColor DarkGray
        Get-Content -Path $LogPath -Tail 15
    }
    exit 0
}

if ($InstallGuard) {
    Install-GuardTask
    exit 0
}

if ($UninstallGuard) {
    if (-not (Test-IsAdmin)) {
        throw "Administrator privileges are required to uninstall $TaskName."
    }
    & schtasks.exe /Delete /TN $TaskName /F 2>&1 | Out-Null
    Write-Host "Removed scheduled task '$TaskName'." -ForegroundColor Yellow
    exit 0
}

if ($ForceFallback) {
    if (-not (Test-IsAdmin)) {
        throw "Administrator privileges are required for -ForceFallback."
    }
    Invoke-Stage1WarpFallback -Reason "Manual -ForceFallback requested by user"
    Write-Host "RDP switched to Microsoft WARP safe mode (bEnumerateHWBeforeSW=0, EnableCrossAdapter=0)." -ForegroundColor Green
    exit 0
}

# Automated watchdog execution modes (Event / Boot / PostEnableCheck)
if (-not [string]::IsNullOrEmpty($Mode)) {
    $createdNew = $false
    $mutex = New-Object System.Threading.Mutex($false, "Global\Viogpu3dRdpGuardMutex", [ref]$createdNew)
    $acquired = $false
    try {
        try {
            $acquired = $mutex.WaitOne(2000)
        } catch [System.Threading.AbandonedMutexException] {
            $acquired = $true
        }
        if (-not $acquired) {
            exit 0
        }

        if ($Mode -eq "PostEnableCheck") {
            $since = if ($SinceTicks -gt 0) {
                ([DateTime]::new($SinceTicks, [DateTimeKind]::Utc)).ToLocalTime()
            } else {
                (Get-Date).AddSeconds(-2)
            }
            Write-GuardLog "PostEnableCheck armed for 18s (since=$($since.ToString('HH:mm:ss')))."
            for ($i = 0; $i -lt 6; $i++) {
                Start-Sleep -Seconds 3
                if (Invoke-HealthCheck -WindowStart $since -Stage1CrashThreshold 1) {
                    break
                }
            }
        } elseif ($Mode -eq "Boot") {
            # Sweep 3 times after boot in case DWM entered a crash loop before event subscriptions initialized.
            foreach ($delay in @(6, 8, 10)) {
                Start-Sleep -Seconds $delay
                $since = (Get-Date).AddSeconds(-120)
                if (Invoke-HealthCheck -WindowStart $since -Stage1CrashThreshold 2) {
                    Start-Sleep -Seconds 10
                    Invoke-HealthCheck -WindowStart $since -Stage1CrashThreshold 2 | Out-Null
                    break
                }
            }
        } else {
            # Event-triggered mode (also invoked by BootTrigger): evaluate immediately, then re-check
            # at +6s (and +14s during the first 90s after boot) so multi-crash bursts are always caught.
            $uptimeSec = [Environment]::TickCount64 / 1000.0
            $delays = if ($uptimeSec -lt 90) { @(0, 6, 8, 10) } else { @(0, 6) }
            foreach ($d in $delays) {
                if ($d -gt 0) { Start-Sleep -Seconds $d }
                if (Invoke-HealthCheck -WindowStart (Get-Date).AddSeconds(-90) -Stage1CrashThreshold 2) {
                    break
                }
            }
        }
    } finally {
        if ($acquired) {
            try { $mutex.ReleaseMutex() } catch {}
        }
        $mutex.Dispose()
    }
    exit 0
}

Write-Host "Usage:" -ForegroundColor Yellow
Write-Host "  .\scripts\rdp-guard.ps1 -InstallGuard    # Install SYSTEM event+boot RDP failsafe task"
Write-Host "  .\scripts\rdp-guard.ps1 -Status          # Show guard status, flags, backup, and log"
Write-Host "  .\scripts\rdp-guard.ps1 -ForceFallback   # Immediately switch RDP to WARP safe mode"
Write-Host "  .\scripts\rdp-guard.ps1 -UninstallGuard  # Remove scheduled task"
