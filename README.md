# virtio-gpu-win

[![Build & ABI Check](https://github.com/799953468/virtio-gpu-win/actions/workflows/ci.yml/badge.svg)](https://github.com/799953468/virtio-gpu-win/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2021%20(no__std%20KMD)-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6?logo=windows)](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/)
[![License](https://img.shields.io/badge/License-Non--Commercial%20Attribution-red)](LICENSE)

**English** | [简体中文](README.zh-CN.md)

A pure-Rust Windows **WDDM VirtIO-GPU 3D Accelerator Driver Stack** (`viogpu3d.sys` + `viogpu3d_umd.dll` + `viogpu-ctl.exe`), targeting QEMU `virtio-vga-gl` / `virtio-gpu-gl-pci` devices (`PCI\VEN_1AF4&DEV_1050`) with **VirGL**, **Venus (Vulkan)**, **Zero-Copy Resource Blobs**, and **EDID** support.

> [!WARNING]
> **Experimental Kernel Driver — Test in Isolated VMs Only**
>
> `viogpu3d.sys` runs in Windows **Ring 0** kernel mode and requires `bcdedit /set testsigning on` (with Secure Boot disabled). Although the workspace passes automated WDK ABI checks, `__chkstk` kernel-stack audits, and QEMU-emulated end-to-end 3D tests, live guest bring-up is under active development. Always test inside a snapshot-backed VM and never on a production host.

---

## Highlights

- **Pure-Rust Ring 0 WDDM Kernel Driver (`viogpu3d.sys`)** — `#![no_std]` native Windows kernel binary (`/SUBSYSTEM:NATIVE /ENTRY:DriverEntry`) linked directly against Microsoft WDK 10.0.26100 (`displib.lib`, `ntoskrnl.lib`, `hal.lib`, `BufferOverflowFastFailK.lib`), audited to prohibit user-mode DLL imports and `__chkstk` stack overflows.
- **Byte-Exact WDK ABI Verification** — C verifiers (`tools/verify-wddm-abi/`) compiled directly against official WDK 10.0.26100 headers (`dispmprt.h`, `d3dkmddi.h`, `d3d10umddi.h`) guarantee Rust `wddm-sys` struct sizes and field offsets match Windows binary layouts.
- **D3D11 UMD + DXBC-to-TGSI Translator + Venus Vulkan ICD (`viogpu3d_umd.dll`)** — Exports `OpenAdapter10_2`, `OpenAdapter`, and Khronos Vulkan ICD entry points (`vk_icdNegotiateLoaderICDInterfaceVersion`, `vk_icdGetInstanceProcAddr`, `vk_icdGetPhysicalDeviceProcAddr`), including a Rust DXBC SM4/SM5 → Gallium TGSI shader translator and VirGL command encoder.
- **Built-In QEMU `virtio-vga-gl` Emulator (`viogpu-emu`)** — Software PCI + Split Virtqueue + VirGL/Venus/Blob/EDID device emulator enabling fast, deterministic unit and end-to-end testing on any Windows x64 machine without needing a live VM.
- **Zero-Admin Local WDK Bootstrap** — `scripts/setup-wdk.ps1` fetches the official `Microsoft.Windows.WDK.x64` NuGet package locally into `.wdk/` so you can compile, run `InfVerif`, `Inf2Cat`, and test-sign drivers without a system-wide WDK installation.
- **Ring 0 Boot Telemetry** — Writes structured diagnostic progress (`DiagStage`, `DiagBarMask`, `DiagInitErr`, `DiagFeatLo/Hi`, `DiagCaps`, `DiagQai`) to `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d` for debugger-free guest bring-up troubleshooting.

---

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
                         ▼ (viogpu-abi: 19 Escape Opcodes + DMA Packets)
         [ viogpu3d.sys (Ring 0 WDDM Display Miniport KMD) ]
           • DriverEntry -> DxgkInitialize (WDDM 1.3 bring-up / WDDM 2.0 ABI)
           • Multi-engine topology (Node 0: 3D, Node 1: Copy)
           • Aperture + Host-Visible SHM BAR segments
           • Split Virtqueue (controlq + cursorq) & DIRQL-safe Fence ISR/DPC
                         │
                         ▼ (VirtIO 1.2 Modern PCI MMIO + DMA)
     [ QEMU virtio-vga-gl (virglrenderer / Venus) or viogpu-emu ]
```

For a deeper technical breakdown (DDI lifecycle, Escape ABI, kernel stack safety, and registry telemetry decoding), see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Feature & Implementation Status

| Component | Status | Notes |
|---|---|---|
| VirtIO 1.2 Modern PCI + Split Virtqueue (`controlq` / `cursorq`) | Implemented | 64-bit BAR mapping, feature negotiation, fence ISR/DPC |
| VirtIO-GPU 2D/3D/Blob/EDID/Cursor protocol | Implemented | `no_std` wire structures, VirGL encoder/decoder, Venus framing |
| WDDM KMD (`viogpu3d.sys`) | Active Bring-Up | Registers WDDM 1.3 (`0x4002`) with WDDM 2.0 ABI bindings; stack-safe (`no __chkstk`), DIRQL-safe scanout deferral, Ring 0 registry telemetry |
| D3D11 UMD (`viogpu3d_umd.dll`) | Experimental | `OpenAdapter10_2` + DXBC SM4/SM5 → TGSI translator + VirGL submission pipeline |
| Venus Vulkan ICD (`virtio_icd.json`) | Experimental | Khronos ICD negotiation, instance/physical device enumeration over Venus contexts |
| QEMU Software Emulator & E2E Tests (`viogpu-emu`) | Passing | Full UMD → DXBC → TGSI → VirGL → KMD → VirtQueue → Fence E2E coverage |
| WDK Packaging & Test Signing (`viogpu3d.inf` / `.cat`) | Passing | Verified with `InfVerif`, `Inf2Cat`, and `signtool` |

---

## Workspace Layout

```text
virtio-gpu-win/
├── crates/
│   ├── virtio-gpu-proto/   # no_std VirtIO 1.2 PCI, Split Virtqueue, VirtIO-GPU 2D/3D/Blob/EDID, VirGL & Venus wire types
│   ├── viogpu-abi/         # no_std shared KMD <-> UMD binary ABI (19 Escape opcodes, PrivateDriverData, DMA headers)
│   ├── wddm-sys/           # no_std Windows NT Kernel, WDDM KMD & D3D11 UMD FFI bindings verified against WDK 10.0.26100
│   ├── virtio-gpu-device/  # no_std hardware-agnostic VirtIO-GPU 3D driver engine (PCI discovery, capsets, resources, fences)
│   ├── viogpu3d-kmd/       # Ring 0 Windows WDDM Display Miniport Driver (viogpu3d.sys)
│   ├── viogpu3d-umd/       # User-Mode Display Driver (D3D11 UMD + DXBC->TGSI + Venus Vulkan ICD -> viogpu3d_umd.dll)
│   ├── viogpu-emu/         # Software QEMU virtio-vga-gl emulator + automated E2E 3D tests
│   └── viogpu-ctl/         # Diagnostic, shader translation, VirGL disassembler & 3D test CLI (viogpu-ctl.exe)
├── packaging/
│   ├── viogpu3d.inf        # Windows 10/11 x64 Display Driver INF
│   └── virtio_icd.json     # Khronos Vulkan ICD manifest
├── scripts/
│   ├── setup-wdk.ps1       # Downloads WDK 10.0.26100 NuGet locally into .wdk/
│   ├── verify-abi.ps1      # Compiles & runs C ABI layout verifiers against WDK headers
│   ├── build-driver.ps1    # Tests, builds KMD/UMD/CLI, and audits PE headers/imports/exports
│   ├── package-driver.ps1  # Runs InfVerif, Inf2Cat, and SHA-256 test signing into dist\viogpu3d\
│   ├── install-local-test.ps1 # Helper for guest test-signing prep, install, telemetry & rollback
│   └── run-qemu.ps1        # Sample QEMU virtio-vga-gl guest launch script
├── tools/
│   └── verify-wddm-abi/    # C ABI verification programs (verify_kmd_abi.c, verify_umd_abi.c)
└── docs/
    └── ARCHITECTURE.md     # Architecture & Ring 0 diagnostics reference
```

---

## Prerequisites & Quick Start

### Requirements

- **OS**: Windows 10 / 11 x64
- **Rust**: `stable-x86_64-pc-windows-msvc`
- **Build Tools**: Visual Studio 2022 (or Build Tools) with MSVC x64 C++ toolset and Windows 11 SDK (`10.0.26100`)
- **WDK**: Official Microsoft WDK `10.0.26100.6584` (bootstrapped automatically via NuGet, no Admin required)

### 1. Bootstrap WDK & Verify ABI

```powershell
.\scripts\setup-wdk.ps1
.\scripts\verify-abi.ps1
```

### 2. Run Unit & Emulated E2E Tests

```powershell
cargo test --workspace
```

### 3. Build, Audit & Package the Driver

```powershell
# Build viogpu3d.sys, viogpu3d_umd.dll, viogpu-ctl.exe and audit PE headers, imports, exports & stack safety
.\scripts\build-driver.ps1

# Validate INF (InfVerif), generate catalog (Inf2Cat), and test-sign into dist\viogpu3d\
.\scripts\package-driver.ps1
```

---

## CLI Usage (`viogpu-ctl`)

`viogpu-ctl.exe` can talk to either a live `viogpu3d.sys` WDDM adapter via `D3DKMTEscape` or the built-in QEMU software emulator (`--emu`):

```powershell
# Inspect emulated QEMU VirtIO-GPU 3D capabilities (omit --emu inside a Windows guest with viogpu3d.sys)
.\dist\viogpu3d\viogpu-ctl.exe info --emu

# Run end-to-end D3D11 UMD -> DXBC-to-TGSI -> VirGL -> KMD -> VirtQueue -> GPU fence test
.\dist\viogpu3d\viogpu-ctl.exe test-3d --emu

# Translate DXBC SM4/SM5 bytecode (file path or built-in sample) to Gallium TGSI shader IR
.\dist\viogpu3d\viogpu-ctl.exe dxbc-to-tgsi sample

# Encode and disassemble a sample VirGL 3D command stream
.\dist\viogpu3d\viogpu-ctl.exe disasm-virgl
```

---

## Testing Inside a Windows Guest VM (QEMU)

1. **Launch QEMU** with `virtio-vga-gl` (see [scripts/run-qemu.ps1](scripts/run-qemu.ps1)):
   ```bash
   qemu-system-x86_64 -machine q35 -m 8G -smp 4 \
     -device virtio-vga-gl,edid=on,xres=1920,yres=1080,blob=on,hostmem=4G,venus=on \
     -display sdl,gl=on ...
   ```
2. **Prepare test-signing** inside the Windows guest (Administrator PowerShell, Secure Boot disabled):
   ```powershell
   .\scripts\install-local-test.ps1 -Prepare
   # Reboot the guest VM after this step
   ```
3. **Install & verify** the driver after reboot:
   ```powershell
   .\scripts\install-local-test.ps1 -Install
   ```
4. **Rollback** to Microsoft Basic Display Adapter if needed:
   ```powershell
   .\scripts\install-local-test.ps1 -Uninstall
   ```

### Live Boot Diagnostics

When `viogpu3d.sys` starts, it records Ring 0 telemetry values under `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d`:

```powershell
Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d" |
    Select-Object DiagStage, DiagBarMask, DiagInitErr, DiagFeatLo, DiagFeatHi, DiagCaps, DiagQai
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#ring-0-boot-diagnostics) for stage numbers and error code decoding.

---

## Roadmap

- [ ] Complete live Windows 10/11 guest WDDM bring-up under QEMU `virtio-vga-gl` (Code 43 elimination & stable DWM desktop composition)
- [ ] Upgrade active KMD registration from WDDM 1.3 bring-up mode to full WDDM 2.0+ (GPUVA / monitored fences)
- [ ] Expand D3D11 UMD DDI coverage and DXBC SM4/SM5 → TGSI instruction set support
- [ ] Expand Venus Vulkan ICD to full command buffer submission and WSI presentation
- [ ] Support multi-head EDID scanouts and dynamic resolution switching

---

## Contributing

Contributions for non-commercial research and development are welcome! Please read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request or issue.

---

## License

Copyright (c) 2026 **799953468**.

This project is licensed under the **VirtIO-GPU-Win Non-Commercial Attribution License 1.0 (NC-BY-1.0)** — see [LICENSE](LICENSE) for full terms.

- **Non-Commercial Only (不可商用)**: Free to use, study, modify, and distribute for personal, educational, academic, and non-commercial purposes. Any commercial use requires prior written permission from the author.
- **Attribution Required (二次开发必须标注)**: Any redistribution, fork, or derivative work MUST retain the original copyright notice and `LICENSE` file, and clearly attribute **799953468** and `https://github.com/799953468/virtio-gpu-win`.
