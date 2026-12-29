<#
.SYNOPSIS
    Launches a Windows 10/11 guest VM under QEMU with VirtIO-GPU 3D (VirGL + Blob + Venus) enabled.
.DESCRIPTION
    Requires QEMU 9.2+ with virglrenderer (and Venus support enabled on the host).
    Adjust -DiskImage and -OvmfCode paths for your host machine before running.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$DiskImage,
    [string]$Memory = "8G",
    [int]$Cpus = 4,
    [string]$HostMem = "4G",
    [switch]$EnableVenus
)

$gpuOpts = "virtio-vga-gl,edid=on,xres=1920,yres=1080,blob=on,hostmem=$HostMem"
if ($EnableVenus) {
    $gpuOpts = "$gpuOpts,venus=on"
}

$argsList = @(
    "-machine", "q35",
    "-m", $Memory,
    "-smp", "$Cpus",
    "-device", $gpuOpts,
    "-display", "sdl,gl=on",
    "-drive", "file=$DiskImage,if=virtio,format=qcow2",
    "-device", "virtio-keyboard-pci",
    "-device", "virtio-tablet-pci"
)

Write-Host "QEMU Command:" -ForegroundColor Cyan
Write-Host ("qemu-system-x86_64 " + ($argsList -join " "))
& qemu-system-x86_64 @argsList
