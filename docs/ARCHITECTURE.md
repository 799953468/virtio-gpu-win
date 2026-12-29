# Architecture & Bring-Up Diagnostics

This document describes the internal design of **virtio-gpu-win** and how to diagnose live Windows guest bring-up issues.

---

## 1. High-Level Stack

The workspace separates hardware protocol definitions, OS-independent driver state machines, Windows kernel bindings, and user-mode graphics APIs into eight focused crates:

| Layer | Crate(s) | Execution Mode | Responsibility |
|---|---|---|---|
| Wire Protocols | `virtio-gpu-proto` | `no_std` | OASIS VirtIO 1.2 Modern PCI capabilities, Split Virtqueue ring math, VirtIO-GPU 2D/3D/Blob/EDID/Cursor structs, VirGL command encoder/decoder, Venus protocol, DXGI ↔ Gallium `PipeFormat` conversion |
| KMD ↔ UMD Contract | `viogpu-abi` | `no_std` | Binary-stable `D3DKMTEscape` request/response structs (19 opcodes), `PrivateDriverData`, and DMA packet headers shared by KMD, UMD, and `viogpu-ctl` |
| OS FFI Bindings | `wddm-sys` | `no_std` | Windows NT kernel primitives (`ntoskrnl`, `hal`), WDDM KMD (`dispmprt.h`, `d3dkmddi.h`), and D3D11 UMD (`d3d10umddi.h`) bindings verified byte-for-byte against WDK `10.0.26100` |
| Core Driver Engine | `virtio-gpu-device` | `no_std` | Hardware-agnostic `VirtioGpuDevice<B: VirtioHardwareBus>`: PCI cap parsing, feature negotiation, capset/EDID discovery, context/resource/blob/scanout/fence management, Escape & DMA dispatch |
| Kernel Driver | `viogpu3d-kmd` | Ring 0 (`viogpu3d.sys`) | `DriverEntry` → `DxgkInitialize`, WDDM DDI callbacks, `KernelPciBus` (MMIO/DMA/PCI config via `dxgkrnl`), ISR/DPC fence completion, Ring 0 registry diagnostics |
| User-Mode Driver | `viogpu3d-umd` | Ring 3 (`viogpu3d_umd.dll`) | D3D11 WDDM UMD (`OpenAdapter10_2`), DXBC SM4/SM5 → Gallium TGSI shader translator, VirGL submission, Khronos Venus Vulkan ICD |
| Verification & Tools | `viogpu-emu`, `viogpu-ctl` | Ring 3 (std) | Software QEMU `virtio-vga-gl` emulator powering automated E2E tests and the `viogpu-ctl.exe` diagnostic CLI |

---

## 2. KMD ↔ UMD Escape ABI (`viogpu-abi`)

User-mode components (`viogpu3d_umd.dll` and `viogpu-ctl.exe`) communicate with `viogpu3d.sys` via `D3DKMTEscape`, routed into `DxgkDdiEscape` → `VirtioGpuDevice::handle_escape`.

Every escape buffer starts with `ViogpuEscapeHeader` (`magic = VIOGPU_ABI_MAGIC`, `opcode`, `size`, `status`). Supported opcodes include:

- **Adapter & Capabilities**: `QueryAdapterCaps`, `GetCapset`, `GetResourceInfo`
- **Contexts**: `CreateContext`, `DestroyContext`
- **Resources & Blobs**: `CreateResource3d`, `CreateBlob`, `DestroyResource`, `AttachResource`, `DetachResource`, `MapBlob`, `UnmapBlob`
- **Transfers & 3D Submission**: `TransferToHost3d`, `TransferFromHost3d`, `Submit3d`
- **Synchronization & Presentation**: `WaitFence`, `PollFence`, `FlushScanout`, `PresentBlit`

---

## 3. Kernel Safety & ABI Guarantees

### 3.1 WDK Header Layout Verification

`tools/verify-wddm-abi/verify_kmd_abi.c` and `verify_umd_abi.c` compile against the official Microsoft WDK `10.0.26100` headers and assert exact `sizeof` and `offsetof` values matching `crates/wddm-sys`. Run `.\scripts\verify-abi.ps1` after any change to WDDM structs.

### 3.2 Kernel Stack Safety (`__chkstk` Prohibition)

Windows x64 kernel threads have a fixed **24 KiB** stack. If any function allocates ≥ 4 KiB on the stack, MSVC/LLVM emits a call to `__chkstk`. Because `viogpu3d.sys` is linked with `/NODEFAULTLIB`, large stack frames can cause kernel stack exhaustion (`BSOD 0x50` / `0x7F`).

- Large structures (`DRIVER_INITIALIZATION_DATA`, `VirtioGpuDevice`, adapter context) are heap-allocated via the non-paged kernel pool (`ExAllocatePool2` / `Box::new`).
- `scripts/build-driver.ps1` audits `dumpbin /imports` and fails the build if `__chkstk` or any user-mode DLL (`KERNEL32`, `VCRUNTIME`, `api-ms-win`) is imported.

### 3.3 DIRQL Safety

In WDDM, `DxgkDdiInterruptRoutine`, `DxgkDdiSetVidPnSourceAddress`, and `DxgkDdiSetVidPnSourceVisibility` can run at `DIRQL`.

- The KMD caches the VirtIO `ISR_CFG` MMIO virtual address in an `AtomicPtr<u8>` (`isr_mmio_va`) for lock-free interrupt acknowledgement.
- Scanout updates initiated at DIRQL are recorded in lock-free atomics (`pending_scanout_*`) and drained safely at `DISPATCH_LEVEL` inside `DxgkDdiDpcRoutine`.

---

## 4. Ring 0 Boot Diagnostics

To aid bring-up inside VMs without attaching WinDbg over KDNET, `viogpu3d.sys` writes `REG_DWORD` telemetry values at `PASSIVE_LEVEL` under:

```text
HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d
```

| Value Name | Meaning |
|---|---|
| `DiagStage` | Furthest initialization stage reached (`1`–`5`, see below) |
| `DiagBarMask` | PCI BAR bitmask: bits `0..5` = BAR has non-zero length, bits `8..13` = BAR successfully MMIO-mapped |
| `DiagInitErr` | Encoded NTSTATUS or `DeviceError` if initialization failed (`0` on success) |
| `DiagFeatLo` / `DiagFeatHi` | Lower / upper 32 bits of negotiated 64-bit VirtIO feature mask |
| `DiagCaps` | Packed caps: bits `0..7` = scanout count, bits `8..15` = device `num_capsets`, bits `16..23` = queried capsets count |
| `DiagQai` | Last `DXGK_QUERYADAPTERINFOTYPE` value received by `DxgkDdiQueryAdapterInfo` |

### `DiagStage` Values

| Stage | Milestone |
|---|---|
| `1` | `DriverEntry` entered |
| `2` | `DxgkDdiAddDevice` allocated `ViogpuAdapter` |
| `3` | `DxgkDdiStartDevice` entered (before `DxgkCbGetDeviceInformation`) |
| `4` | PCI BARs parsed and mapped; entering `VirtioGpuDevice::init` |
| `5` | `VirtioGpuDevice::init` succeeded; VirtIO-GPU 3D hardware ready |

### `DiagInitErr` Encoding (for `VirtioGpuDevice::init` failures)

| Value / Range | Meaning |
|---|---|
| `0x00000101` | `PciConfigReadFailed` |
| `0x00000110 | bar` | `BarNotMapped(bar)` |
| `0x00000120` | `OutOfBoundsAccess` |
| `0x00000130` | `DmaAllocationFailed` |
| `0x00000200` | `Virtqueue` initialization or submission error |
| `0x00000300 | tag` | `MissingCapability` (`tag` = first ASCII byte of missing cap name) |
| `0x00000400` | `FeatureNegotiationFailed` |
| `0x50000000 | code` | `DeviceRejectedCommand(code)` (lower 28 bits of VirtIO-GPU error response) |
| `0x60000000 | type` | `InvalidResponseType(type)` |
| `0x00000700` | `CommandTimeout` |
| `0x00000800` | `NotSupported` |
| `0x00000900` | `InvalidParameter` |
| `0x00000A00` | `NotFound` |
| `0x00000B00` | `OutOfShmSpace` |
