<#
.SYNOPSIS
    Downloads and extracts the official Microsoft.Windows.WDK.x64 NuGet package locally into .wdk/.
.DESCRIPTION
    Allows building viogpu3d.sys and verifying WDDM ABI headers without requiring Administrator privileges
    or a system-wide WDK installation.
#>
[CmdletBinding()]
param(
    [string]$WdkVersion = "10.0.26100.6584",
    [string]$OutputRoot = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($OutputRoot)) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
    $OutputRoot = Join-Path $RepoRoot ".wdk"
}

$TargetDir = Join-Path $OutputRoot $WdkVersion
$DisplibPath = Join-Path $TargetDir "c\Lib\10.0.26100.0\km\x64\displib.lib"

if (Test-Path $DisplibPath) {
    Write-Host "WDK $WdkVersion is already installed at $TargetDir" -ForegroundColor Green
    exit 0
}

New-Item -ItemType Directory -Force -Path $OutputRoot | Out-Null
$ZipPath = Join-Path $OutputRoot "microsoft.windows.wdk.x64.$WdkVersion.zip"
$Url = "https://api.nuget.org/v3-flatcontainer/microsoft.windows.wdk.x64/$WdkVersion/microsoft.windows.wdk.x64.$WdkVersion.nupkg"

Write-Host "Downloading Microsoft.Windows.WDK.x64 $WdkVersion from NuGet..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $Url -OutFile $ZipPath

Write-Host "Extracting WDK to $TargetDir..." -ForegroundColor Cyan
Expand-Archive -Path $ZipPath -DestinationPath $TargetDir -Force
Remove-Item -Force $ZipPath

if (-not (Test-Path $DisplibPath)) {
    throw "WDK extraction completed but expected file not found: $DisplibPath"
}

Write-Host "WDK $WdkVersion ready at $TargetDir" -ForegroundColor Green
