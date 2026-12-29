# virtio-gpu-win

A pure-Rust Windows **WDDM 2.0 VirtIO-GPU 3D Accelerator Driver Stack** (`viogpu3d.sys` + `viogpu3d_umd.dll` + `viogpu-ctl.exe`), targeting QEMU `virtio-vga-gl` / `virtio-gpu-gl-pci` devices (`PCI\VEN_1AF4&DEV_1050`) with **VirGL**, **Venus (Vulkan)**, **Zero-Copy Resource Blobs**, and **EDID** support.

## Architecture

```text
  [ Windows Apps: Direct3D 11 / Vulkan / viogpu-ctl ]
                         │
        ┌────────────────┴────────────────┐
        ▼                                 ▼
[ viogpu3d_umd.dll (D3D11 UMD) ]   [ viogpu3d_umd.dll (Vulkan ICD) ]
  • OpenAdapter10_2                  • vk_icdNegotiateLoaderICDInterfaceVersion
  • DXBC SM4/SM5 -> Gallium TGSI     • Venus-over-VirtIO context & blob framing
  • VirGL 3D command encoder         • D3DKMTEscape kernel bridge
        │                                 │
        └────────────────┬────────────────┘
                         ▼ (viogpu-abi: Escape + DMA Packets)
         [ viogpu3d.sys (Ring 0 WDDM 2.0 KMD) ]
           • DriverEntry -> DxgkInitialize (WDDM 2.0, 0x5023)
           • Multi-engine topology (Node 0: 3D, Node 1: Copy)
           • Aperture + Host-Visible SHM BAR segments
           • Split Virtqueue (controlq + cursorq) & Fence ISR/DPC
                         │
                         ▼ (VirtIO 1.2 Modern PCI MMIO + DMA)
     [ QEMU virtio-vga-gl (virglrenderer / Venus) or viogpu-emu ]
```

## Workspace Crates

| Crate | Kind | Description |
|---|---|---|
| `crates/virtio-gpu-proto` | `no_std` lib | OASIS VirtIO 1.2 PCI caps, lock-free Split Virtqueue, VirtIO-GPU 2D/3D/Blob/EDID/Cursor wire types, VirGL encoder/decoder (`virgl_protocol.h`), Venus protocol, DXGI ↔ Gallium `PipeFormat` mapping |
| `crates/viogpu-abi` | `no_std` lib | Shared binary ABI between `viogpu3d.sys`, `viogpu3d_umd.dll`, and `viogpu-ctl.exe` (19 Escape opcodes, PrivateDriverData, DMA packet headers) |
| `crates/wddm-sys` | `no_std` lib | Windows NT Kernel, WDDM 2.0 KMD (`dispmprt.h`, `d3dkmddi.h`), and D3D11 UMD (`d3d10umddi.h`) FFI bindings, verified byte-for-byte against Microsoft WDK 10.0.26100 headers |
| `crates/virtio-gpu-device` | `no_std` lib | Hardware-agnostic VirtIO-GPU 3D driver engine (PCI cap discovery, feature negotiation, capset/EDID discovery, context/resource/blob/scanout/fence lifecycle, Escape & DMA dispatchers) |
| `crates/viogpu3d-kmd` | `no_std` `.sys` | Real Ring 0 Windows WDDM 2.0 Display Miniport Driver (`viogpu3d.sys`), linked directly against WDK `displib.lib`, `ntoskrnl.lib`, `hal.lib`, `BufferOverflowFastFailK.lib` |
| `crates/viogpu3d-umd` | `cdylib` `.dll` | Real Windows User-Mode Display Driver (`viogpu3d_umd.dll`) exporting `OpenAdapter10_2`, `OpenAdapter`, and Khronos Vulkan ICD entry points, with a Rust DXBC SM4/SM5 → TGSI shader translator |
| `crates/viogpu-emu` | lib + E2E tests | Software QEMU `virtio-vga-gl` PCI + Split Virtqueue + VirGL/Venus/Blob/EDID emulator powering automated end-to-end tests |
| `crates/viogpu-ctl` | CLI `.exe` | Diagnostic tool (`info`, `test-3d`, `dxbc-to-tgsi`, `disasm-virgl`) supporting both live `viogpu3d.sys` (`D3DKMTEscape`) and `--emu` mode |

## Prerequisites & Setup

- Windows 10/11 x64
- Rust toolchain (`stable-x86_64-pc-windows-msvc`)
- Visual Studio with MSVC x64 C++ Build Tools & Windows SDK 10.0.26100
- Official Microsoft WDK 10.0.26100 (automatically downloaded via NuGet without Administrator rights):

```powershell
.\scripts\setup-wdk.ps1
```

## Build, Verify, and Package

```powershell
# 1. Verify Rust wddm-sys struct sizes & offsets against WDK 10.0.26100 C headers
.\scripts\verify-abi.ps1

# 2. Run all unit and end-to-end QEMU-emulated 3D pipeline tests
cargo test --workspace

# 3. Build viogpu3d.sys, viogpu3d_umd.dll, viogpu-ctl.exe and audit PE headers/imports/exports
.\scripts\build-driver.ps1

# 4. Validate INF (InfVerif), generate catalog (Inf2Cat), and test-sign package into dist\viogpu3d\
.\scripts\package-driver.ps1
```

## CLI Usage (`viogpu-ctl`)

```powershell
# Inspect emulated QEMU VirtIO-GPU 3D capabilities (or omit --emu on a Windows VM with viogpu3d.sys)
.\dist\viogpu3d\viogpu-ctl.exe info --emu

# Run end-to-end D3D11 UMD -> DXBC-to-TGSI -> VirGL -> KMD -> VirtQueue -> GPU fence test
.\dist\viogpu3d\viogpu-ctl.exe test-3d --emu

# Translate DXBC SM4/SM5 bytecode to Gallium TGSI shader IR
.\dist\viogpu3d\viogpu-ctl.exe dxbc-to-tgsi sample

# Disassemble a VirGL 3D command stream
.\dist\viogpu3d\viogpu-ctl.exe disasm-virgl
```

## Deploying in a Windows Guest VM (QEMU)

1. Start QEMU with VirtIO-GPU 3D enabled (see `scripts/run-qemu.ps1`):
   ```bash
   qemu-system-x86_64 -machine q35 -m 8G -smp 4 \
     -device virtio-vga-gl,edid=on,xres=1920,yres=1080,blob=on,hostmem=4G,venus=on \
     -display sdl,gl=on ...
   ```
2. Inside the Windows guest (elevated PowerShell), enable test-signing and trust the test certificate:
   ```powershell
   bcdedit /set testsigning on
   # Reboot the guest VM, then install the packaged driver:
   pnputil /add-driver .\viogpu3d.inf /install
   ```
3. Verify the active driver:
   ```powershell
   .\viogpu-ctl.exe info
   .\viogpu-ctl.exe test-3d
   ```
