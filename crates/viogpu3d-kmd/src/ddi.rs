//! Complete WDDM 2.0 (`0x5023`) Display Miniport DDI implementation for VirtIO-GPU 3D.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use viogpu_abi::{
    alloc_flags, submit_flags, ViogpuAllocationPrivateData, ViogpuContextPrivateData,
    ViogpuEscapeAdapterCaps, ViogpuEscapeCreateBlob, ViogpuEscapeCreateContext,
    ViogpuEscapeCreateResource3d, ViogpuEscapeDestroyContext, ViogpuEscapeFence,
    ViogpuEscapeHeader, ViogpuEscapeOpcode, ViogpuEscapeResourceOp, ViogpuEscapeSubmit3d,
    ViogpuEscapeTransfer3d, ViogpuEscapeUmdDiag, ViogpuEscapeUmdLog, ViogpuStatus,
    ViogpuSubmitPrivateData, VIOGPU_ABI_MAGIC, VIOGPU_MAX_INLINE_SUBMIT_BYTES,
};
use virtio_gpu_device::{
    DeviceError, DmaAllocation, VirtioBusError, VirtioGpuDevice, SUBMIT_3D_HEADER_SIZE,
};
use virtio_gpu_proto::gpu::VirtioGpuRect;
use virtio_gpu_proto::pci::isr_status;
use wddm_sys::kmd::*;
use wddm_sys::nt::*;

use crate::alloc_km::{klog_err, klog_info};
use crate::bus::KernelPciBus;

/// KMD per-adapter state owned by `dxgkrnl.sys` between `DxgkDdiAddDevice` and `DxgkDdiRemoveDevice`.
pub struct ViogpuAdapter {
    pub pdo: *mut DEVICE_OBJECT,
    pub dxgk_interface: DXGKRNL_INTERFACE,
    pub device_info: DXGK_DEVICE_INFO,
    pub start_info: DXGK_START_INFO,
    pub gpu: Option<Box<VirtioGpuDevice<KernelPciBus>>>,
    /// Cached MMIO virtual address of VirtIO `ISR_CFG` for lock-free DIRQL interrupt handling.
    pub isr_mmio_va: AtomicPtr<u8>,
    /// Highest physical address acceptable for `PASSIVE_LEVEL` contiguous DMA allocations.
    pub highest_physical_address: i64,
    pub lock: KSPIN_LOCK,
    /// Notification event signaled from `DxgkDdiDpcRoutine` whenever QEMU completes any
    /// VirtIO-GPU `controlq` fence, enabling ~50 us interrupt-driven wakeups at `PASSIVE_LEVEL`
    /// instead of 15.6 ms `KeDelayExecutionThread` polling sleeps.
    pub fence_event: KEVENT,
    pub vsync_timer: KTIMER,
    pub vsync_dpc: KDPC,
    pub vsync_active: AtomicBool,
    pub vsync_enabled: AtomicBool,
    pub pending_vsync_dirty: AtomicBool,
    pub pending_fence_dirty: AtomicBool,
    pub pending_fence_id: AtomicU32,
    pub pending_node_ordinal: AtomicU32,
    pub pending_engine_ordinal: AtomicU32,
    pub pending_preempt_dirty: AtomicBool,
    pub pending_preempt_fence_id: AtomicU32,
    pub pending_preempt_node: AtomicU32,
    pub pending_preempt_engine: AtomicU32,
    /// QPC timestamp when `DxgkDdiPreemptCommand` was received (enables 200 ms safety valve).
    pub pending_preempt_start_qpc: AtomicU64,
    /// Cached `KeQueryPerformanceCounter` frequency in Hz.
    pub qpc_freq_hz: AtomicU64,
    pub last_completed_fence: AtomicU32,
    /// Latest completed VirtIO-GPU 64-bit fence ID mirrored atomically for lock-free fence polling.
    pub last_completed_virtio_fence: AtomicU64,
    pub last_primary_address: AtomicU64,
    pub last_submitted_fence: AtomicU32,
    /// Last PCI/MSI-X message number observed in `DxgkDdiInterruptRoutine` (for `DxgkCbSynchronizeExecution`).
    pub irq_message_number: AtomicU32,
    /// Last non-zero NTSTATUS returned by `DxgkCbSynchronizeExecution` (0 = all succeeded).
    pub sync_exec_err: AtomicU32,
    pub flushed_sync_err: AtomicU32,
    /// Lock-free pending scanout update queued from DIRQL (`DxgkDdiSetVidPnSourceAddress` /
    /// `DxgkDdiSetVidPnSourceVisibility`) and drained safely at `DISPATCH_LEVEL` in `DxgkDdiDpcRoutine`.
    pub pending_scanout_dirty: AtomicBool,
    pub pending_scanout_id: AtomicU32,
    pub pending_scanout_res_id: AtomicU32,
    pub pending_scanout_width: AtomicU32,
    pub pending_scanout_height: AtomicU32,
    pub cursor_res_id: u32,
    pub cursor_visible: bool,
    /// Bitmask of `DXGK_QUERYADAPTERINFOTYPE` values queried by `dxgkrnl.sys` (telemetry).
    pub qai_mask: AtomicU32,
    /// Bitmask of post-StartDevice DDIs invoked by `dxgkrnl.sys` (telemetry).
    pub ddi_mask: AtomicU32,
    pub flushed_ddi_mask: AtomicU32,
    /// One-shot milestone mask for `DIAG_LAST_DDI` so hot DDIs never hit the registry repeatedly.
    pub diag_last_ddi_seen: AtomicU32,
    /// Packed diagnostic sizes: `(phys_caps_size << 16) | driver_caps_size`.
    pub qai_sizes: AtomicU32,
    /// Accumulated UMD runtime diagnostic telemetry across all processes.
    pub umd_diag_flags: AtomicU32,
    pub umd_diag_err: AtomicU32,
    pub umd_diag_proc: AtomicU32,
    pub umd_diag_devs: AtomicU32,
    pub umd_diag_opens: AtomicU32,
    pub umd_diag_draws: AtomicU32,
    pub umd_diag_presents: AtomicU32,
    pub last_umd_counts_packed: AtomicU32,
    pub umd_diag_log: alloc::vec::Vec<u8>,
    /// Reusable NonPagedPool stripe buffers (up to 2 x 2 MiB) for `TransferFromHost3d` /
    /// `TransferToHost3d` escapes, eliminating per-transfer big-pool alloc/free churn.
    pub escape_stripe_pool: alloc::vec::Vec<alloc::vec::Vec<u8>>,
}

/// Per-process KMD state (`DxgkDdiCreateProcess`).
pub struct ViogpuProcess {
    pub dxgk_process: HANDLE,
    pub default_ctx_id: u32,
}

/// Per-device KMD state (`DxgkDdiCreateDevice`).
/// Tracks Escape-created VirGL contexts and non-WDDM-owned resources so abrupt process
/// termination (`TerminateProcess`) never leaks host GPU resources or Ring 0 DMA backing pages.
pub struct ViogpuDeviceHandle {
    pub adapter: *mut ViogpuAdapter,
    pub dxgk_device: HANDLE,
    pub virtio_ctx_id: u32,
    pub owned_escape_ctxs: alloc::vec::Vec<u32>,
    pub owned_escape_resources: BTreeSet<u32>,
}

/// Per-context KMD state (`DxgkDdiCreateContext`).
pub struct ViogpuContextHandle {
    pub device: *mut ViogpuDeviceHandle,
    pub node_ordinal: u32,
    pub virtio_ctx_id: u32,
}

/// Per-allocation KMD state (`DxgkDdiCreateAllocation`).
pub struct ViogpuAllocationHandle {
    pub host_res_id: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub pipe_format: u32,
    pub pitch: u32,
    pub byte_size: usize,
    pub is_primary: bool,
    pub is_3d: bool,
    pub is_blob: bool,
}

/// Cached QPC frequency (Hz) and peak spinlock hold duration (microseconds) for Ring 0
/// contention diagnostics (`DiagMaxLockUs`), updated lock-free after releasing the spinlock.
static KMD_QPC_FREQ_HZ: AtomicU64 = AtomicU64::new(0);
static KMD_MAX_LOCK_US: AtomicU32 = AtomicU32::new(0);
static KMD_FLUSHED_MAX_LOCK_US: AtomicU32 = AtomicU32::new(0);

struct SpinLockGuard {
    lock: *mut KSPIN_LOCK,
    old_irql: KIRQL,
    start_qpc: u64,
}

impl SpinLockGuard {
    unsafe fn acquire(lock: *mut KSPIN_LOCK) -> Self {
        let old_irql = KeAcquireSpinLockRaiseToDpc(lock);
        let start_qpc = KeQueryPerformanceCounter(core::ptr::null_mut()) as u64;
        Self {
            lock,
            old_irql,
            start_qpc,
        }
    }
}

impl Drop for SpinLockGuard {
    fn drop(&mut self) {
        unsafe {
            let end_qpc = KeQueryPerformanceCounter(core::ptr::null_mut()) as u64;
            KeReleaseSpinLock(self.lock, self.old_irql);
            let freq = KMD_QPC_FREQ_HZ.load(Ordering::Relaxed);
            if freq > 0 && end_qpc > self.start_qpc {
                let us = ((end_qpc - self.start_qpc).saturating_mul(1_000_000) / freq)
                    .min(u32::MAX as u64) as u32;
                KMD_MAX_LOCK_US.fetch_max(us, Ordering::Relaxed);
            }
        }
    }
}

/// Writes a diagnostic `REG_DWORD` value under `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d`
/// at `PASSIVE_LEVEL` so boot/start failures can be diagnosed without a live kernel debugger.
unsafe fn kdiag_u32(name_utf16_nul: &[u16], val: u32) {
    const SVC_PATH: [u16; 9] = [
        b'v' as u16,
        b'i' as u16,
        b'o' as u16,
        b'g' as u16,
        b'p' as u16,
        b'u' as u16,
        b'3' as u16,
        b'd' as u16,
        0,
    ];
    let mut v = val;
    let _ = RtlWriteRegistryValue(
        RTL_REGISTRY_SERVICES,
        SVC_PATH.as_ptr(),
        name_utf16_nul.as_ptr(),
        REG_DWORD,
        (&mut v as *mut u32) as PVOID,
        4,
    );
}

/// Reads a `REG_DWORD` configuration value under `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d`
/// at `PASSIVE_LEVEL`, returning `default` if missing or of an unexpected type.
unsafe fn kreg_read_u32(name_utf16_nul: &[u16], default: u32) -> u32 {
    const SVC_PATH: [u16; 9] = [
        b'v' as u16,
        b'i' as u16,
        b'o' as u16,
        b'g' as u16,
        b'p' as u16,
        b'u' as u16,
        b'3' as u16,
        b'd' as u16,
        0,
    ];
    let mut result = default;
    let mut default_val = default;
    let mut table = [
        RTL_QUERY_REGISTRY_TABLE {
            QueryRoutine: core::ptr::null_mut(),
            Flags: RTL_QUERY_REGISTRY_DIRECT
                | RTL_QUERY_REGISTRY_TYPECHECK
                | (REG_DWORD << RTL_QUERY_REGISTRY_TYPECHECK_SHIFT),
            Name: name_utf16_nul.as_ptr() as *mut u16,
            EntryContext: (&mut result as *mut u32) as PVOID,
            DefaultType: REG_DWORD,
            DefaultData: (&mut default_val as *mut u32) as PVOID,
            DefaultLength: 4,
        },
        RTL_QUERY_REGISTRY_TABLE::default(),
    ];
    let status = RtlQueryRegistryValues(
        RTL_REGISTRY_SERVICES,
        SVC_PATH.as_ptr(),
        table.as_mut_ptr(),
        core::ptr::null_mut(),
        core::ptr::null_mut(),
    );
    if status == STATUS_SUCCESS {
        result
    } else {
        default
    }
}

/// Cached value of `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d\EnableCrossAdapter`.
/// When `false` (default), `CrossAdapterResource` (`0x10`) stays cleared so `RdpIdd.dll` binds
/// RDP sessions to WARP. Set `EnableCrossAdapter = 1` (DWORD) and restart the adapter/VM to
/// advertise `CrossAdapterResource` for hardware 3D RDP testing.
static ENABLE_CROSS_ADAPTER: AtomicBool = AtomicBool::new(false);

const CFG_ENABLE_CROSS_ADAPTER: [u16; 19] = [
    b'E' as u16, b'n' as u16, b'a' as u16, b'b' as u16, b'l' as u16, b'e' as u16,
    b'C' as u16, b'r' as u16, b'o' as u16, b's' as u16, b's' as u16,
    b'A' as u16, b'd' as u16, b'a' as u16, b'p' as u16, b't' as u16, b'e' as u16, b'r' as u16, 0,
];

/// Writes a diagnostic `REG_SZ` string under `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d`
/// at `PASSIVE_LEVEL` for high-signal live UMD playback diagnostics.
unsafe fn kdiag_str(name_utf16_nul: &[u16], ascii: &[u8]) {
    const SVC_PATH: [u16; 9] = [
        b'v' as u16,
        b'i' as u16,
        b'o' as u16,
        b'g' as u16,
        b'p' as u16,
        b'u' as u16,
        b'3' as u16,
        b'd' as u16,
        0,
    ];
    const REG_SZ: u32 = 1;
    let mut wide = alloc::vec::Vec::new();
    if wide.try_reserve_exact(ascii.len() + 1).is_err() {
        return;
    }
    for &b in ascii {
        wide.push(b as u16);
    }
    wide.push(0);
    let _ = RtlWriteRegistryValue(
        RTL_REGISTRY_SERVICES,
        SVC_PATH.as_ptr(),
        name_utf16_nul.as_ptr(),
        REG_SZ,
        wide.as_mut_ptr() as PVOID,
        (wide.len() * 2) as ULONG,
    );
}

fn encode_device_error(e: DeviceError) -> u32 {
    match e {
        DeviceError::Bus(VirtioBusError::PciConfigReadFailed) => 0x101,
        DeviceError::Bus(VirtioBusError::BarNotMapped(b)) => 0x110 | (b as u32),
        DeviceError::Bus(VirtioBusError::OutOfBoundsAccess) => 0x120,
        DeviceError::Bus(VirtioBusError::DmaAllocationFailed) => 0x130,
        DeviceError::Virtqueue(_) => 0x200,
        DeviceError::MissingCapability(c) => {
            let tag = c.as_bytes().first().copied().unwrap_or(0) as u32;
            0x300 | tag
        }
        DeviceError::FeatureNegotiationFailed => 0x400,
        DeviceError::DeviceRejectedCommand(code) => 0x5000_0000 | (code & 0x0FFF_FFFF),
        DeviceError::InvalidResponseType(t) => 0x6000_0000 | (t & 0x0FFF_FFFF),
        DeviceError::CommandTimeout => 0x700,
        DeviceError::NotSupported => 0x800,
        DeviceError::InvalidParameter => 0x900,
        DeviceError::NotFound => 0xA00,
        DeviceError::OutOfShmSpace => 0xB00,
    }
}

const DIAG_STAGE: [u16; 10] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'S' as u16, b't' as u16, b'a' as u16,
    b'g' as u16, b'e' as u16, 0,
];
const DIAG_BAR_MASK: [u16; 12] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'B' as u16, b'a' as u16, b'r' as u16,
    b'M' as u16, b'a' as u16, b's' as u16, b'k' as u16, 0,
];
const DIAG_INIT_ERR: [u16; 12] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'I' as u16, b'n' as u16, b'i' as u16,
    b't' as u16, b'E' as u16, b'r' as u16, b'r' as u16, 0,
];
const DIAG_FEAT_LO: [u16; 11] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'F' as u16, b'e' as u16, b'a' as u16,
    b't' as u16, b'L' as u16, b'o' as u16, 0,
];
const DIAG_FEAT_HI: [u16; 11] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'F' as u16, b'e' as u16, b'a' as u16,
    b't' as u16, b'H' as u16, b'i' as u16, 0,
];
const DIAG_CAPS: [u16; 9] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'C' as u16, b'a' as u16, b'p' as u16,
    b's' as u16, 0,
];
const DIAG_QAI: [u16; 8] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'Q' as u16, b'a' as u16, b'i' as u16, 0,
];
const DIAG_DDI: [u16; 8] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'D' as u16, b'd' as u16, b'i' as u16, 0,
];
const DIAG_QAI_SZ: [u16; 10] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'Q' as u16, b'a' as u16, b'i' as u16,
    b'S' as u16, b'z' as u16, 0,
];
const DIAG_SYNC: [u16; 9] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'S' as u16, b'y' as u16, b'n' as u16,
    b'c' as u16, 0,
];
const DIAG_LAST_DDI: [u16; 12] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'L' as u16, b'a' as u16, b's' as u16,
    b't' as u16, b'D' as u16, b'd' as u16, b'i' as u16, 0,
];
const DIAG_UMD_FLAGS: [u16; 13] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'U' as u16, b'm' as u16, b'd' as u16,
    b'F' as u16, b'l' as u16, b'a' as u16, b'g' as u16, b's' as u16, 0,
];
const DIAG_UMD_ERR: [u16; 11] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'U' as u16, b'm' as u16, b'd' as u16,
    b'E' as u16, b'r' as u16, b'r' as u16, 0,
];
const DIAG_UMD_COUNTS: [u16; 14] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'U' as u16, b'm' as u16, b'd' as u16,
    b'C' as u16, b'o' as u16, b'u' as u16, b'n' as u16, b't' as u16, b's' as u16, 0,
];
const DIAG_UMD_PROC: [u16; 12] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'U' as u16, b'm' as u16, b'd' as u16,
    b'P' as u16, b'r' as u16, b'o' as u16, b'c' as u16, 0,
];
const DIAG_LOG: [u16; 8] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'L' as u16, b'o' as u16, b'g' as u16, 0,
];
const DIAG_MAX_LOCK_US: [u16; 14] = [
    b'D' as u16, b'i' as u16, b'a' as u16, b'g' as u16, b'M' as u16, b'a' as u16, b'x' as u16,
    b'L' as u16, b'o' as u16, b'c' as u16, b'k' as u16, b'U' as u16, b's' as u16, 0,
];

/// Records a bit in `adapter.ddi_mask` and flushes any newly accumulated bits (including bits
/// set atomically at DISPATCH_LEVEL / DIRQL) to the registry. MUST only be called at PASSIVE_LEVEL.
#[inline]
unsafe fn record_ddi_bit(adapter: &ViogpuAdapter, bit: u32) {
    let cur = adapter.ddi_mask.fetch_or(bit, Ordering::AcqRel) | bit;
    let flushed = adapter.flushed_ddi_mask.load(Ordering::Acquire);
    if cur != flushed {
        adapter.flushed_ddi_mask.store(cur, Ordering::Release);
        kdiag_u32(&DIAG_DDI, cur);
    }
    let sync_err = adapter.sync_exec_err.load(Ordering::Acquire);
    if sync_err != 0 && adapter.flushed_sync_err.load(Ordering::Acquire) != sync_err {
        adapter.flushed_sync_err.store(sync_err, Ordering::Release);
        kdiag_u32(&DIAG_SYNC, sync_err);
    }
    let lock_peak = KMD_MAX_LOCK_US.load(Ordering::Relaxed);
    let flushed_peak = KMD_FLUSHED_MAX_LOCK_US.load(Ordering::Relaxed);
    if lock_peak > flushed_peak.saturating_add(100) || (flushed_peak == 0 && lock_peak > 0) {
        KMD_FLUSHED_MAX_LOCK_US.store(lock_peak, Ordering::Relaxed);
        kdiag_u32(&DIAG_MAX_LOCK_US, lock_peak);
    }
}

/// Records a one-shot `DIAG_LAST_DDI` milestone at `PASSIVE_LEVEL` without hitting the Windows
/// registry on repeated hot-path `CreateAllocation` / `DestroyAllocation` / `SetPointerShape` calls.
#[inline]
unsafe fn record_last_ddi_once(adapter: &ViogpuAdapter, bit: u32, val: u32) {
    let prev = adapter.diag_last_ddi_seen.fetch_or(bit, Ordering::AcqRel);
    if (prev & bit) == 0 {
        kdiag_u32(&DIAG_LAST_DDI, val);
    }
}

/// Records an atomic telemetry bit safely from any IRQL (DISPATCH_LEVEL / DIRQL) without registry I/O.
#[inline]
fn mark_ddi_bit_atomic(adapter: &ViogpuAdapter, bit: u32) {
    adapter.ddi_mask.fetch_or(bit, Ordering::AcqRel);
}

/// Registers all WDDM 2.0 DDI callbacks with `dxgkrnl.sys` via `DxgkInitialize`.
pub unsafe fn driver_entry(
    driver_object: *mut DRIVER_OBJECT,
    registry_path: *mut UNICODE_STRING,
) -> NTSTATUS {
    if driver_object.is_null() || registry_path.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    klog_info(b"[viogpu3d] DriverEntry: initializing Rust WDDM 2.0 VirtIO-GPU 3D driver\n\0");
    kdiag_u32(&DIAG_STAGE, 1);
    kdiag_u32(&DIAG_INIT_ERR, 0);
    kdiag_u32(&DIAG_QAI, 0);
    kdiag_u32(&DIAG_DDI, 0);
    kdiag_u32(&DIAG_QAI_SZ, 0);
    kdiag_u32(&DIAG_SYNC, 0);
    kdiag_u32(&DIAG_LAST_DDI, 0);
    kdiag_u32(&DIAG_UMD_FLAGS, 0);
    kdiag_u32(&DIAG_UMD_ERR, 0);
    kdiag_u32(&DIAG_UMD_COUNTS, 0);
    kdiag_u32(&DIAG_UMD_PROC, 0);
    KMD_MAX_LOCK_US.store(0, Ordering::Relaxed);
    KMD_FLUSHED_MAX_LOCK_US.store(0, Ordering::Relaxed);
    kdiag_u32(&DIAG_MAX_LOCK_US, 0);
    kdiag_str(&DIAG_LOG, b"");

    let cross_adapter = kreg_read_u32(&CFG_ENABLE_CROSS_ADAPTER, 0) != 0;
    ENABLE_CROSS_ADAPTER.store(cross_adapter, Ordering::Release);
    if cross_adapter {
        klog_info(b"[viogpu3d] EnableCrossAdapter=1: advertising CrossAdapterResource (0x10) for RDP 3D\n\0");
    }

    let mut init = Box::new(DRIVER_INITIALIZATION_DATA::default());
    init.Version = DXGKDDI_INTERFACE_VERSION_WDDM2_0;

    // Lifecycle & PnP
    init.DxgkDdiAddDevice = Some(ddi_add_device);
    init.DxgkDdiStartDevice = Some(ddi_start_device);
    init.DxgkDdiStopDevice = Some(ddi_stop_device);
    init.DxgkDdiRemoveDevice = Some(ddi_remove_device);
    init.DxgkDdiDispatchIoRequest = Some(ddi_dispatch_io_request);
    init.DxgkDdiInterruptRoutine = Some(ddi_interrupt_routine);
    init.DxgkDdiDpcRoutine = Some(ddi_dpc_routine);
    init.DxgkDdiQueryChildRelations = Some(ddi_query_child_relations);
    init.DxgkDdiQueryChildStatus = Some(ddi_query_child_status);
    init.DxgkDdiQueryDeviceDescriptor = Some(ddi_query_device_descriptor);
    init.DxgkDdiSetPowerState = Some(ddi_set_power_state);
    init.DxgkDdiResetDevice = Some(ddi_reset_device);
    init.DxgkDdiUnload = Some(ddi_unload);
    init.DxgkDdiQueryInterface = Some(ddi_query_interface);
    init.DxgkDdiControlEtwLogging = Some(ddi_control_etw_logging);
    init.DxgkDdiNotifySurpriseRemoval = Some(ddi_notify_surprise_removal);
    init.DxgkDdiStopDeviceAndReleasePostDisplayOwnership =
        Some(ddi_stop_device_and_release_post_display);

    // Adapter, Process, Device, Context & Allocations
    init.DxgkDdiQueryAdapterInfo = Some(ddi_query_adapter_info);
    init.DxgkDdiGetNodeMetadata = Some(ddi_get_node_metadata);
    init.DxgkDdiCalibrateGpuClock = Some(ddi_calibrate_gpu_clock);
    init.DxgkDdiFormatHistoryBuffer = Some(ddi_format_history_buffer);
    init.DxgkDdiSetStablePowerState = Some(ddi_set_stable_power_state);
    init.DxgkDdiMapCpuHostAperture = Some(ddi_map_cpu_host_aperture);
    init.DxgkDdiUnmapCpuHostAperture = Some(ddi_unmap_cpu_host_aperture);
    init.DxgkDdiCreateProcess = Some(ddi_create_process);
    init.DxgkDdiDestroyProcess = Some(ddi_destroy_process);
    init.DxgkDdiCreateDevice = Some(ddi_create_device);
    init.DxgkDdiDestroyDevice = Some(ddi_destroy_device);
    init.DxgkDdiCreateContext = Some(ddi_create_context);
    init.DxgkDdiDestroyContext = Some(ddi_destroy_context);
    init.DxgkDdiCreateAllocation = Some(ddi_create_allocation);
    init.DxgkDdiDestroyAllocation = Some(ddi_destroy_allocation);
    init.DxgkDdiDescribeAllocation = Some(ddi_describe_allocation);
    init.DxgkDdiGetStandardAllocationDriverData = Some(ddi_get_standard_allocation_driver_data);
    init.DxgkDdiOpenAllocation = Some(ddi_open_allocation);
    init.DxgkDdiCloseAllocation = Some(ddi_close_allocation);
    init.DxgkDdiAcquireSwizzlingRange = Some(ddi_acquire_swizzling_range);
    init.DxgkDdiReleaseSwizzlingRange = Some(ddi_release_swizzling_range);

    // Command Submission, Paging, Render, Present & Escape
    init.DxgkDdiBuildPagingBuffer = Some(ddi_build_paging_buffer);
    init.DxgkDdiRender = Some(ddi_render);
    init.DxgkDdiRenderGdi = Some(ddi_render_gdi);
    init.DxgkDdiPatch = Some(ddi_patch);
    init.DxgkDdiSubmitCommand = Some(ddi_submit_command);
    init.DxgkDdiSubmitCommandVirtual = Some(ddi_submit_command_virtual);
    init.DxgkDdiSetRootPageTable = Some(ddi_set_root_page_table);
    init.DxgkDdiGetRootPageTableSize = Some(ddi_get_root_page_table_size);
    init.DxgkDdiPreemptCommand = Some(ddi_preempt_command);
    init.DxgkDdiCancelCommand = Some(ddi_cancel_command);
    init.DxgkDdiPresent = Some(ddi_present);
    init.DxgkDdiEscape = Some(ddi_escape);
    init.DxgkDdiQueryCurrentFence = Some(ddi_query_current_fence);

    // VidPN, Scanout & Hardware Cursor
    init.DxgkDdiIsSupportedVidPn = Some(ddi_is_supported_vidpn);
    init.DxgkDdiRecommendFunctionalVidPn = Some(ddi_recommend_functional_vidpn);
    init.DxgkDdiEnumVidPnCofuncModality = Some(ddi_enum_vidpn_cofunc_modality);
    init.DxgkDdiSetVidPnSourceAddress = Some(ddi_set_vidpn_source_address);
    init.DxgkDdiSetVidPnSourceVisibility = Some(ddi_set_vidpn_source_visibility);
    init.DxgkDdiCommitVidPn = Some(ddi_commit_vidpn);
    init.DxgkDdiUpdateActiveVidPnPresentPath = Some(ddi_update_active_vidpn_present_path);
    init.DxgkDdiRecommendMonitorModes = Some(ddi_recommend_monitor_modes);
    init.DxgkDdiQueryVidPnHWCapability = Some(ddi_query_vidpn_hw_capability);
    init.DxgkDdiGetScanLine = Some(ddi_get_scanline);
    init.DxgkDdiControlInterrupt = Some(ddi_control_interrupt);
    init.DxgkDdiSetPalette = Some(ddi_set_palette);
    init.DxgkDdiSetPointerPosition = Some(ddi_set_pointer_position);
    init.DxgkDdiSetPointerShape = Some(ddi_set_pointer_shape);

    // Timeout Detection and Recovery (TDR)
    init.DxgkDdiResetFromTimeout = Some(ddi_reset_from_timeout);
    init.DxgkDdiRestartFromTimeout = Some(ddi_restart_from_timeout);
    init.DxgkDdiCollectDbgInfo = Some(ddi_collect_dbg_info);
    init.DxgkDdiQueryDependentEngineGroup = Some(ddi_query_dependent_engine_group);
    init.DxgkDdiQueryEngineStatus = Some(ddi_query_engine_status);
    init.DxgkDdiResetEngine = Some(ddi_reset_engine);

    DxgkInitialize(driver_object, registry_path, init.as_mut())
}

unsafe extern "system" fn ddi_add_device(
    pdo: *mut DEVICE_OBJECT,
    miniport_device_context: *mut PVOID,
) -> NTSTATUS {
    if pdo.is_null() || miniport_device_context.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut adapter = Box::new(ViogpuAdapter {
        pdo,
        dxgk_interface: core::mem::zeroed(),
        device_info: DXGK_DEVICE_INFO::default(),
        start_info: DXGK_START_INFO::default(),
        gpu: None,
        isr_mmio_va: AtomicPtr::new(core::ptr::null_mut()),
        highest_physical_address: 0x0000_FFFF_FFFF_FFFFi64,
        lock: 0,
        fence_event: KEVENT::default(),
        vsync_timer: KTIMER::default(),
        vsync_dpc: KDPC::default(),
        vsync_active: AtomicBool::new(false),
        vsync_enabled: AtomicBool::new(false),
        pending_vsync_dirty: AtomicBool::new(false),
        pending_fence_dirty: AtomicBool::new(false),
        pending_fence_id: AtomicU32::new(0),
        pending_node_ordinal: AtomicU32::new(0),
        pending_engine_ordinal: AtomicU32::new(0),
        pending_preempt_dirty: AtomicBool::new(false),
        pending_preempt_fence_id: AtomicU32::new(0),
        pending_preempt_node: AtomicU32::new(0),
        pending_preempt_engine: AtomicU32::new(0),
        pending_preempt_start_qpc: AtomicU64::new(0),
        qpc_freq_hz: AtomicU64::new(0),
        last_completed_fence: AtomicU32::new(0),
        last_completed_virtio_fence: AtomicU64::new(0),
        last_primary_address: AtomicU64::new(0),
        last_submitted_fence: AtomicU32::new(0),
        irq_message_number: AtomicU32::new(0),
        sync_exec_err: AtomicU32::new(0),
        flushed_sync_err: AtomicU32::new(0),
        pending_scanout_dirty: AtomicBool::new(false),
        pending_scanout_id: AtomicU32::new(0),
        pending_scanout_res_id: AtomicU32::new(0),
        pending_scanout_width: AtomicU32::new(0),
        pending_scanout_height: AtomicU32::new(0),
        cursor_res_id: 0,
        cursor_visible: false,
        qai_mask: AtomicU32::new(0),
        ddi_mask: AtomicU32::new(0),
        flushed_ddi_mask: AtomicU32::new(0),
        diag_last_ddi_seen: AtomicU32::new(0),
        qai_sizes: AtomicU32::new(0),
        umd_diag_flags: AtomicU32::new(0),
        umd_diag_err: AtomicU32::new(0),
        umd_diag_proc: AtomicU32::new(0),
        umd_diag_devs: AtomicU32::new(0),
        umd_diag_opens: AtomicU32::new(0),
        umd_diag_draws: AtomicU32::new(0),
        umd_diag_presents: AtomicU32::new(0),
        last_umd_counts_packed: AtomicU32::new(0),
        umd_diag_log: alloc::vec::Vec::new(),
        escape_stripe_pool: alloc::vec::Vec::new(),
    });
    KeInitializeSpinLock(&mut adapter.lock);
    KeInitializeEvent(&mut adapter.fence_event, 0 /* NotificationEvent */, 0);
    let mut freq: LARGE_INTEGER = 0;
    let _ = KeQueryPerformanceCounter(&mut freq);
    if freq > 0 {
        adapter.qpc_freq_hz.store(freq as u64, Ordering::Release);
        KMD_QPC_FREQ_HZ.store(freq as u64, Ordering::Release);
    }

    kdiag_u32(&DIAG_STAGE, 2);
    *miniport_device_context = Box::into_raw(adapter) as PVOID;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_start_device(
    miniport_device_context: PVOID,
    dxgk_start_info: *mut DXGK_START_INFO,
    dxgk_interface: *mut DXGKRNL_INTERFACE,
    number_of_video_present_sources: *mut ULONG,
    number_of_children: *mut ULONG,
) -> NTSTATUS {
    if miniport_device_context.is_null()
        || dxgk_start_info.is_null()
        || dxgk_interface.is_null()
        || number_of_video_present_sources.is_null()
        || number_of_children.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }

    let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
    adapter.start_info = *dxgk_start_info;

    // Safely copy only `dxgk_interface->Size` bytes (312 bytes on WDDM 2.0) to avoid
    // reading past the end of `dxgkrnl`'s allocation into an unmapped guard page.
    core::ptr::write_bytes(
        (&mut adapter.dxgk_interface as *mut DXGKRNL_INTERFACE) as *mut u8,
        0,
        size_of::<DXGKRNL_INTERFACE>(),
    );
    let iface_bytes = ((*dxgk_interface).Size as usize).min(size_of::<DXGKRNL_INTERFACE>());
    if iface_bytes < 16 {
        return STATUS_INVALID_PARAMETER;
    }
    core::ptr::copy_nonoverlapping(
        dxgk_interface as *const u8,
        (&mut adapter.dxgk_interface as *mut DXGKRNL_INTERFACE) as *mut u8,
        iface_bytes,
    );

    // Refresh `EnableCrossAdapter` on every PnP start/restart so toggling RDP hardware
    // acceleration or tripping the RDP failsafe takes effect immediately on `/restart-device`
    // without requiring a full driver unload or reboot.
    let cross_adapter = kreg_read_u32(&CFG_ENABLE_CROSS_ADAPTER, 0) != 0;
    ENABLE_CROSS_ADAPTER.store(cross_adapter, Ordering::Release);

    kdiag_u32(&DIAG_STAGE, 3);
    if let Some(get_info) = adapter.dxgk_interface.DxgkCbGetDeviceInformation {
        let status = get_info(adapter.dxgk_interface.DeviceHandle, &mut adapter.device_info);
        if status != STATUS_SUCCESS {
            kdiag_u32(&DIAG_INIT_ERR, status as u32);
            klog_err(b"[viogpu3d] DxgkCbGetDeviceInformation failed\n\0");
            return status;
        }
    }

    let pci_bus = KernelPciBus::from_device_info(adapter.dxgk_interface, &adapter.device_info);
    adapter.highest_physical_address = pci_bus.highest_physical_address;
    let mut bar_mask = 0u32;
    for (idx, b) in pci_bus.bars.iter().enumerate() {
        if b.length > 0 {
            bar_mask |= 1u32 << idx;
        }
        if b.mapped {
            bar_mask |= 1u32 << (idx + 8);
        }
    }
    kdiag_u32(&DIAG_BAR_MASK, bar_mask);
    // Snapshot PCI Command register (offset 0x04) before enabling Bus Master / running init
    let pci_cmd_before = virtio_gpu_device::VirtioHardwareBus::pci_read_u16(&pci_bus, 0x04).unwrap_or(0xFFFF) as u32;
    if (pci_cmd_before & 0x0006) != 0x0006 && pci_cmd_before != 0xFFFF {
        let _ = virtio_gpu_device::VirtioHardwareBus::pci_write_u16(&pci_bus, 0x04, (pci_cmd_before as u16) | 0x0006);
    }
    let pci_cmd_after = virtio_gpu_device::VirtioHardwareBus::pci_read_u16(&pci_bus, 0x04).unwrap_or(0xFFFF) as u32;
    kdiag_u32(&DIAG_CAPS, (pci_cmd_before << 16) | (pci_cmd_after & 0xFFFF));
    kdiag_u32(&DIAG_STAGE, 4);

    match VirtioGpuDevice::init(pci_bus) {
        Ok(gpu) => {
            let scanouts = gpu.config.num_scanouts.clamp(1, 16);
            let isr_va = gpu
                .caps
                .isr_cfg
                .and_then(|r| gpu.bus.mapped_va(r.bar, r.offset))
                .unwrap_or(core::ptr::null_mut());
            *number_of_video_present_sources = scanouts;
            *number_of_children = scanouts;
            kdiag_u32(&DIAG_FEAT_LO, (gpu.negotiated_features & 0xFFFF_FFFF) as u32);
            kdiag_u32(&DIAG_FEAT_HI, (gpu.negotiated_features >> 32) as u32);
            kdiag_u32(
                &DIAG_CAPS,
                (scanouts & 0xFF)
                    | ((gpu.config.num_capsets & 0xFF) << 8)
                    | (((gpu.capsets.len() as u32) & 0xFF) << 16),
            );
            kdiag_u32(&DIAG_STAGE, 5);
            adapter.gpu = Some(gpu);
            adapter.isr_mmio_va.store(isr_va, Ordering::Release);
            // Start a 60 Hz (~16 ms) Ring 0 VSync timer at PASSIVE_LEVEL so `dxgkrnl` / `dwm.exe`
            // receive timely `DXGK_INTERRUPT_CRTC_VSYNC` ticks whenever `DxgkDdiControlInterrupt`
            // enables VSync (prevents Present / Flip / RDP session switch VSync stalls).
            KeInitializeTimer(&mut adapter.vsync_timer);
            KeInitializeDpc(
                &mut adapter.vsync_dpc,
                vsync_dpc_routine,
                (adapter as *mut ViogpuAdapter) as PVOID,
            );
            adapter.vsync_active.store(true, Ordering::Release);
            let _ = KeSetTimerEx(&mut adapter.vsync_timer, -160_000, 16, &mut adapter.vsync_dpc);
            klog_info(b"[viogpu3d] VirtIO-GPU 3D hardware initialized successfully\n\0");
            STATUS_SUCCESS
        }
        Err(e) => {
            kdiag_u32(&DIAG_INIT_ERR, encode_device_error(e));
            klog_err(b"[viogpu3d] VirtioGpuDevice::init failed\n\0");
            STATUS_UNSUCCESSFUL
        }
    }
}

unsafe extern "system" fn ddi_stop_device(miniport_device_context: PVOID) -> NTSTATUS {
    if !miniport_device_context.is_null() {
        let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
        record_ddi_bit(adapter, 1 << 2);
        adapter
            .isr_mmio_va
            .store(core::ptr::null_mut(), Ordering::SeqCst);
        if adapter.vsync_active.swap(false, Ordering::SeqCst) {
            adapter.vsync_enabled.store(false, Ordering::SeqCst);
            let _ = KeCancelTimer(&mut adapter.vsync_timer);
            KeFlushQueuedDpcs();
        }
        // Take ownership under the spinlock, then drop at PASSIVE_LEVEL so VirtIO hardware reset
        // and MmFreeContiguousMemory / MmUnmapIoSpace never execute while holding a DISPATCH_LEVEL lock.
        let (old_gpu, old_stripes) = {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            adapter.cursor_res_id = 0;
            adapter.cursor_visible = false;
            adapter.last_completed_virtio_fence.store(0, Ordering::Release);
            let stripes = core::mem::take(&mut adapter.escape_stripe_pool);
            (adapter.gpu.take(), stripes)
        };
        drop(old_stripes);
        drop(old_gpu);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_remove_device(miniport_device_context: PVOID) -> NTSTATUS {
    if !miniport_device_context.is_null() {
        let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
        if adapter.vsync_active.swap(false, Ordering::SeqCst) {
            adapter.vsync_enabled.store(false, Ordering::SeqCst);
            let _ = KeCancelTimer(&mut adapter.vsync_timer);
            KeFlushQueuedDpcs();
        }
        let _ = Box::from_raw(miniport_device_context as *mut ViogpuAdapter);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_dispatch_io_request(
    _miniport_device_context: PVOID,
    _vidpn_source_id: ULONG,
    _video_request_packet: PVOID,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_interrupt_routine(
    miniport_device_context: PVOID,
    message_number: ULONG,
) -> BOOLEAN {
    if miniport_device_context.is_null() {
        return 0;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    adapter.irq_message_number.store(message_number, Ordering::Relaxed);
    let isr_ptr = adapter.isr_mmio_va.load(Ordering::Acquire);
    if isr_ptr.is_null() {
        return 0;
    }

    // Lock-free DIRQL read-to-clear of VirtIO PCI ISR status register.
    let isr = core::ptr::read_volatile(isr_ptr);
    if (isr & (isr_status::QUEUE_INTERRUPT | isr_status::CONFIG_INTERRUPT)) != 0 {
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
        return 1;
    }
    0
}

struct NotifyInterruptCtx {
    dxgk_interface: *const DXGKRNL_INTERFACE,
    data: DXGKARGCB_NOTIFY_INTERRUPT_DATA,
}

unsafe extern "system" fn sync_notify_interrupt_cb(context: PVOID) -> BOOLEAN {
    let ctx = &*(context as *const NotifyInterruptCtx);
    let iface = &*ctx.dxgk_interface;
    if let Some(notify_int) = iface.DxgkCbNotifyInterrupt {
        notify_int(iface.DeviceHandle, &ctx.data);
    }
    1
}

/// Dispatches `DxgkCbNotifyInterrupt` at DIRQL via `DxgkCbSynchronizeExecution`, with automatic
/// fallback to direct `DxgkCbNotifyInterrupt` if `DxgkCbSynchronizeExecution` returns an error
/// (e.g., when QEMU PCIe exposes no legacy INTx / different MSI-X vector) so WDDM fences and
/// VSync ticks are NEVER silently lost.
unsafe fn dispatch_notify_interrupt(
    adapter: &ViogpuAdapter,
    data: DXGKARGCB_NOTIFY_INTERRUPT_DATA,
) {
    let mut delivered = false;
    if let Some(sync_exec) = adapter.dxgk_interface.DxgkCbSynchronizeExecution {
        let mut ctx = NotifyInterruptCtx {
            dxgk_interface: &adapter.dxgk_interface,
            data,
        };
        let mut ret: BOOLEAN = 0;
        let msg_num = adapter.irq_message_number.load(Ordering::Relaxed);
        let st = sync_exec(
            adapter.dxgk_interface.DeviceHandle,
            sync_notify_interrupt_cb,
            (&mut ctx as *mut NotifyInterruptCtx) as PVOID,
            msg_num,
            &mut ret,
        );
        if st == STATUS_SUCCESS && ret != 0 {
            delivered = true;
            mark_ddi_bit_atomic(adapter, 1 << 20);
        } else {
            adapter.sync_exec_err.store(st as u32, Ordering::Release);
            mark_ddi_bit_atomic(adapter, 1 << 21);
        }
    }
    if !delivered {
        if let Some(notify_int) = adapter.dxgk_interface.DxgkCbNotifyInterrupt {
            notify_int(adapter.dxgk_interface.DeviceHandle, &data);
        }
    }
}

/// Returns `true` when `candidate` is non-zero and strictly newer than `cur` (32-bit wrap-safe).
#[inline]
fn fence_is_newer(candidate: u32, cur: u32) -> bool {
    candidate != 0 && (cur == 0 || (candidate.wrapping_sub(cur) as i32) > 0)
}

/// Returns the newer of two 32-bit WDDM fences (treating `0` as "none").
#[inline]
fn fence_max(a: u32, b: u32) -> u32 {
    if a == 0 {
        b
    } else if b == 0 {
        a
    } else if (a.wrapping_sub(b) as i32) >= 0 {
        a
    } else {
        b
    }
}

/// Advances `adapter.last_completed_fence` monotonically (32-bit wrap-safe) and returns `true`
/// only when `fence_id` is strictly newer than the last notified fence.
fn try_advance_completed_fence(adapter: &ViogpuAdapter, fence_id: u32) -> bool {
    if fence_id == 0 {
        return false;
    }
    loop {
        let cur = adapter.last_completed_fence.load(Ordering::Acquire);
        if cur != 0 && (fence_id.wrapping_sub(cur) as i32) <= 0 {
            return false;
        }
        if adapter
            .last_completed_fence
            .compare_exchange_weak(cur, fence_id, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
}

/// Safely invokes `DxgkCbNotifyInterrupt` at DIRQL via `DxgkCbSynchronizeExecution` as required
/// by the WDK SAL contract (`_IRQL_requires_(HIGH_LEVEL)`).
unsafe fn notify_dma_completed_at_dirql(
    adapter: &ViogpuAdapter,
    submission_fence_id: u32,
    node_ordinal: u32,
    engine_ordinal: u32,
) {
    let mut data: DXGKARGCB_NOTIFY_INTERRUPT_DATA = core::mem::zeroed();
    data.InterruptType = interrupt_type::DMA_COMPLETED;
    data.u.DmaCompleted = DXGK_INTERRUPT_DMA_COMPLETED {
        SubmissionFenceId: submission_fence_id,
        NodeOrdinal: node_ordinal,
        EngineOrdinal: engine_ordinal,
    };
    dispatch_notify_interrupt(adapter, data);
}

/// Safely signals `DXGK_INTERRUPT_DMA_PREEMPTED` at DIRQL in response to `DxgkDdiPreemptCommand`.
/// Without this notification, `VidSch` stalls for 2 seconds and triggers `LKD_0x141` TDR (`p4=4`)
/// on every context preemption (boot DWM startup, session switch, or multi-app GPU sharing).
unsafe fn notify_dma_preempted_at_dirql(
    adapter: &ViogpuAdapter,
    preemption_fence_id: u32,
    last_completed_fence_id: u32,
    node_ordinal: u32,
    engine_ordinal: u32,
) {
    let mut data: DXGKARGCB_NOTIFY_INTERRUPT_DATA = core::mem::zeroed();
    data.InterruptType = interrupt_type::DMA_PREEMPTED;
    data.u.DmaPreempted = DXGK_INTERRUPT_DMA_PREEMPTED {
        PreemptionFenceId: preemption_fence_id,
        LastCompletedFenceId: last_completed_fence_id,
        NodeOrdinal: node_ordinal,
        EngineOrdinal: engine_ordinal,
    };
    dispatch_notify_interrupt(adapter, data);
}

/// Safely signals a 60 Hz `DXGK_INTERRUPT_CRTC_VSYNC` interrupt at DIRQL so `dxgkrnl` retires
/// queued VSync flips and wakes `dwm.exe` / DXGI `WaitForVBlank` promptly.
unsafe fn notify_vsync_at_dirql(adapter: &ViogpuAdapter, target_id: u32) {
    let mut data: DXGKARGCB_NOTIFY_INTERRUPT_DATA = core::mem::zeroed();
    data.InterruptType = interrupt_type::CRTC_VSYNC;
    data.u.CrtcVsync = DXGK_INTERRUPT_CRTC_VSYNC {
        VidPnTargetId: target_id,
        PhysicalAddress: adapter.last_primary_address.load(Ordering::Acquire) as PHYSICAL_ADDRESS,
        PhysicalAdapterMask: 1,
    };
    data.Flags = 1; // ValidPhysicalAdapterMask
    dispatch_notify_interrupt(adapter, data);
}

unsafe extern "system" fn vsync_dpc_routine(
    _dpc: *mut KDPC,
    deferred_context: PVOID,
    _sys_arg1: PVOID,
    _sys_arg2: PVOID,
) {
    if deferred_context.is_null() {
        return;
    }
    let adapter = &*(deferred_context as *const ViogpuAdapter);
    if !adapter.vsync_active.load(Ordering::Acquire) {
        return;
    }
    let mut need_dpc = false;
    if adapter.vsync_enabled.load(Ordering::Acquire) {
        adapter.pending_vsync_dirty.store(true, Ordering::Release);
        need_dpc = true;
    }
    // Always poll `controlq` within <= 16 ms if any submitted WDDM fence or preemption request
    // has not yet been notified to `VidSch` (prevents TDR 0x141 when IRQs are coalesced).
    let submitted = adapter.last_submitted_fence.load(Ordering::Acquire);
    let completed = adapter.last_completed_fence.load(Ordering::Acquire);
    if (submitted != 0 && submitted != completed)
        || adapter.pending_preempt_dirty.load(Ordering::Acquire)
    {
        need_dpc = true;
    }
    if need_dpc {
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }
}

unsafe extern "system" fn ddi_dpc_routine(miniport_device_context: PVOID) {
    if miniport_device_context.is_null() {
        return;
    }
    let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
    mark_ddi_bit_atomic(adapter, 1 << 19);
    let (
        target_completed,
        completed_node,
        completed_engine,
        preempt_req,
    ) = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => {
                let drained = gpu.drain_completed_queues();
                adapter
                    .last_completed_virtio_fence
                    .store(gpu.last_completed_fence, Ordering::Release);
                if drained > 0 {
                    KeSetEvent(&mut adapter.fence_event, 0, 0);
                }

                // Drain any deferred scanout flip / visibility change queued from DIRQL
                // using a single batched doorbell VMEXIT (zero busy-wait at DISPATCH_LEVEL).
                if adapter.pending_scanout_dirty.swap(false, Ordering::AcqRel) {
                    let scanout_id = adapter.pending_scanout_id.load(Ordering::Acquire);
                    let res_id = adapter.pending_scanout_res_id.load(Ordering::Acquire);
                    let width = adapter.pending_scanout_width.load(Ordering::Acquire);
                    let height = adapter.pending_scanout_height.load(Ordering::Acquire);
                    let rect = VirtioGpuRect {
                        x: 0,
                        y: 0,
                        width,
                        height,
                    };
                    if let Err(DeviceError::Virtqueue(_)) =
                        gpu.set_scanout_and_flush_async(scanout_id, res_id, rect)
                    {
                        // Re-arm scanout flip if `controlq` was transiently full so the next IRQ/VSync retries.
                        adapter.pending_scanout_dirty.store(true, Ordering::Release);
                    }
                }

                let submitted = adapter.last_submitted_fence.load(Ordering::Acquire);
                let mut target = gpu.last_completed_wddm_fence;
                let mut c_node = 0u32;
                let mut c_engine = 0u32;
                let has_wddm = gpu.has_in_flight_wddm_fence();
                // Strict FIFO ordering: never retire an unlinked/paging `pending_fence_id` ahead
                // of earlier HW-linked WDDM submissions still executing on QEMU `controlq`.
                if !has_wddm {
                    if adapter.pending_fence_dirty.swap(false, Ordering::AcqRel) {
                        let pf = adapter.pending_fence_id.load(Ordering::Acquire);
                        if fence_is_newer(pf, target) {
                            target = pf;
                            c_node = adapter.pending_node_ordinal.load(Ordering::Acquire);
                            c_engine = adapter.pending_engine_ordinal.load(Ordering::Acquire);
                        }
                    }
                    if submitted != 0 {
                        target = fence_max(target, submitted);
                    }
                }
                // Strict WDDM invariant: never report a fence newer than `last_submitted_fence`
                // (prevents BugCheck 0x119 parameter 1 = 0x1 DRIVER_REPORTED_INVALID_FENCE_ID).
                if submitted == 0 {
                    target = 0;
                } else if fence_is_newer(target, submitted) {
                    target = submitted;
                }

                // Handle `DxgkDdiPreemptCommand`:
                // - Fast path (`!has_wddm`): all submitted WDDM fences already finished even if
                //   unrelated `DxgkDdiEscape` commands remain on `controlq` -> complete preemption
                //   immediately with `completed_id == last_submitted_fence` (zero resubmit churn).
                // - Safety valve (`has_wddm` for >= 200 ms): detach remaining WDDM fences, roll
                //   `last_submitted_fence` back to `completed_id` so subsequent DPCs can NEVER
                //   report a preempted fence (zero BugCheck 0x119), and complete preemption well
                //   before Windows' 2000 ms `LKD_0x141_Tdr:6` timeout.
                let preempt = if adapter.pending_preempt_dirty.load(Ordering::Acquire) {
                    let force_preempt = if has_wddm {
                        let start_qpc = adapter.pending_preempt_start_qpc.load(Ordering::Acquire);
                        let now_qpc = KeQueryPerformanceCounter(core::ptr::null_mut()) as u64;
                        let freq = adapter.qpc_freq_hz.load(Ordering::Acquire).max(10_000_000);
                        let cap_ticks = freq / 5; // 200 ms
                        now_qpc.saturating_sub(start_qpc) >= cap_ticks
                    } else {
                        false
                    };
                    if !has_wddm || force_preempt {
                        adapter.pending_preempt_dirty.store(false, Ordering::Release);
                        let completed_id = fence_max(
                            adapter.last_completed_fence.load(Ordering::Acquire),
                            target,
                        );
                        if force_preempt {
                            gpu.clear_in_flight_wddm_fences();
                            gpu.last_completed_wddm_fence = completed_id;
                            adapter
                                .last_submitted_fence
                                .store(completed_id, Ordering::Release);
                            adapter.pending_fence_dirty.store(false, Ordering::Release);
                            adapter.pending_fence_id.store(0, Ordering::Release);
                        }
                        Some((
                            adapter.pending_preempt_fence_id.load(Ordering::Acquire),
                            completed_id,
                            adapter.pending_preempt_node.load(Ordering::Acquire),
                            adapter.pending_preempt_engine.load(Ordering::Acquire),
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };

                (target, c_node, c_engine, preempt)
            }
            None => return,
        }
    };

    let mut notified_any = false;

    // Notify VidSch ONCE at DIRQL with the highest completed WDDM fence (completing all earlier
    // fences in a single DIRQL synchronization instead of N redundant DIRQL transitions).
    if target_completed != 0 && try_advance_completed_fence(adapter, target_completed) {
        notify_dma_completed_at_dirql(adapter, target_completed, completed_node, completed_engine);
        notified_any = true;
    }

    if let Some((preempt_id, completed_id, node, engine)) = preempt_req {
        notify_dma_preempted_at_dirql(adapter, preempt_id, completed_id, node, engine);
        notified_any = true;
    }

    if adapter.pending_vsync_dirty.swap(false, Ordering::AcqRel) {
        if adapter.vsync_enabled.load(Ordering::Acquire) {
            notify_vsync_at_dirql(adapter, 0);
            notified_any = true;
        }
    }

    if notified_any {
        if let Some(notify_dpc) = adapter.dxgk_interface.DxgkCbNotifyDpc {
            notify_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }
}

unsafe extern "system" fn ddi_query_child_relations(
    miniport_device_context: PVOID,
    child_relations: *mut DXGK_CHILD_DESCRIPTOR,
    child_relations_size: ULONG,
) -> NTSTATUS {
    if miniport_device_context.is_null() || child_relations.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 1);
    let count = adapter
        .gpu
        .as_ref()
        .map_or(1, |g| g.config.num_scanouts.clamp(1, 16)) as usize;
    let max_entries = (child_relations_size as usize) / size_of::<DXGK_CHILD_DESCRIPTOR>();
    if max_entries < count + 1 {
        return STATUS_BUFFER_TOO_SMALL;
    }

    for i in 0..count {
        let desc = &mut *child_relations.add(i);
        *desc = DXGK_CHILD_DESCRIPTOR::default();
        desc.ChildDeviceType = TYPE_VIDEO_OUTPUT;
        desc.ChildCapabilities.VideoOutput[0] = D3DKMDT_VOT_HD15;
        desc.ChildCapabilities.HpdAwareness = 1; // HpdAwarenessAlwaysConnected
        desc.AcpiUid = 0;
        desc.ChildUid = i as u32;
    }
    // Null-terminating entry required by WDDM
    *child_relations.add(count) = DXGK_CHILD_DESCRIPTOR::default();
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_child_status(
    miniport_device_context: PVOID,
    child_status: *mut DXGK_CHILD_STATUS,
    _non_destructive_only: BOOLEAN,
) -> NTSTATUS {
    if miniport_device_context.is_null() || child_status.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 9);
    let cs = &mut *child_status;
    if cs.Type == STATUS_CONNECTION {
        let connected = adapter
            .gpu
            .as_ref()
            .and_then(|g| g.scanouts.get(cs.ChildUid as usize))
            .map_or(cs.ChildUid == 0, |s| s.enabled || cs.ChildUid == 0);
        cs.Value[0] = u32::from(connected);
        STATUS_SUCCESS
    } else if cs.Type == STATUS_ROTATION {
        cs.Value[0] = 0;
        STATUS_SUCCESS
    } else {
        STATUS_NOT_SUPPORTED
    }
}

unsafe extern "system" fn ddi_query_device_descriptor(
    miniport_device_context: PVOID,
    child_uid: ULONG,
    device_descriptor: *mut DXGK_DEVICE_DESCRIPTOR,
) -> NTSTATUS {
    if miniport_device_context.is_null() || device_descriptor.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    let desc = &mut *device_descriptor;
    let edid = match adapter
        .gpu
        .as_ref()
        .and_then(|g| g.scanouts.get(child_uid as usize))
    {
        Some(s) if !s.edid.is_empty() => &s.edid,
        _ => return STATUS_GRAPHICS_DATASET_IS_EMPTY,
    };

    let offset = desc.DescriptorOffset as usize;
    if offset >= edid.len() || desc.DescriptorBuffer.is_null() {
        return STATUS_GRAPHICS_DATASET_IS_EMPTY;
    }
    let to_copy = (desc.DescriptorLength as usize).min(edid.len() - offset);
    core::ptr::copy_nonoverlapping(
        edid.as_ptr().add(offset),
        desc.DescriptorBuffer as *mut u8,
        to_copy,
    );
    desc.DescriptorLength = to_copy as u32;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_power_state(
    _miniport_device_context: PVOID,
    _hardware_uid: ULONG,
    _device_power_state: u32,
    _action_type: u32,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_device(_miniport_device_context: PVOID) {}

unsafe extern "system" fn ddi_unload() {
    klog_info(b"[viogpu3d] Driver unloaded\n\0");
}

unsafe extern "system" fn ddi_query_interface(
    _miniport_device_context: PVOID,
    _query_interface: PVOID,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_control_etw_logging(_enable: BOOLEAN, _flags: ULONG, _level: UCHAR) {}

unsafe extern "system" fn ddi_notify_surprise_removal(
    miniport_device_context: PVOID,
    _removal_type: u32,
) -> NTSTATUS {
    ddi_stop_device(miniport_device_context)
}

unsafe extern "system" fn ddi_stop_device_and_release_post_display(
    miniport_device_context: PVOID,
    _target_id: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    _display_info: PVOID,
) -> NTSTATUS {
    ddi_stop_device(miniport_device_context)
}

unsafe extern "system" fn ddi_query_adapter_info(
    h_adapter: HANDLE,
    args: *const DXGKARG_QUERYADAPTERINFO,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let q = &*args;
    let bit = if q.Type < 32 { 1u32 << q.Type } else { 0x8000_0000 };
    let prev_mask = adapter.qai_mask.fetch_or(bit, Ordering::AcqRel);
    if (prev_mask & bit) == 0 {
        kdiag_u32(&DIAG_QAI, prev_mask | bit);
    }

    match q.Type {
        query_adapter_info::UMDRIVERPRIVATE => {
            if q.pOutputData.is_null() || (q.OutputDataSize as usize) < size_of::<ViogpuEscapeAdapterCaps>() {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out_slice = core::slice::from_raw_parts_mut(
                q.pOutputData as *mut u8,
                q.OutputDataSize as usize,
            );
            let hdr = ViogpuEscapeHeader::new(
                ViogpuEscapeOpcode::QueryAdapterCaps,
                size_of::<ViogpuEscapeAdapterCaps>() as u32,
            );
            core::ptr::write_unaligned(out_slice.as_mut_ptr() as *mut ViogpuEscapeHeader, hdr);
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.handle_escape(out_slice);
                STATUS_SUCCESS
            } else {
                STATUS_DEVICE_REMOVED
            }
        }
        query_adapter_info::DRIVERCAPS => {
            let sz = q.OutputDataSize & 0xFFFF;
            let combined = adapter.qai_sizes.fetch_or(sz, Ordering::AcqRel) | sz;
            kdiag_u32(&DIAG_QAI_SZ, combined);
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < DXGK_DRIVERCAPS_WDDM1_3_SIZE
            {
                return STATUS_BUFFER_TOO_SMALL;
            }
            // Write directly into caller buffer to avoid placing a 576-byte struct on the kernel stack.
            let out_bytes = q.pOutputData as *mut u8;
            core::ptr::write_bytes(out_bytes, 0, q.OutputDataSize as usize);

            let caps = &mut *(q.pOutputData as *mut DXGK_DRIVERCAPS_WDDM2_0);
            caps.HighestAcceptableAddress = 0x0000_FFFF_FFFF_FFFFi64;
            caps.MaxAllocationListSlotId = 32;
            caps.ApertureSegmentCommitLimit = 512 * 1024 * 1024;
            caps.MaxPointerWidth = 64;
            caps.MaxPointerHeight = 64;
            caps.PointerCaps = 0x3; // Color | MaskedColor
            caps.MaxQueuedFlipOnVSync = 1;
            // FlipOnVSyncWithNoWait (0x1) | FlipOnVSyncMmIo (0x2) | FlipInterval (0x4).
            // Leave FlipIndependent (0x10) and SupportDirectFlip cleared because VirtIO-GPU has no
            // hardware MPO planes; this prevents Windows 11 DWM DirectFlip handoff clipping/flicker
            // when toast notifications overlap Electron/Chromium or taskbar DirectComposition surfaces.
            caps.FlipCaps = 0x07;
            // MultiEngineAware (0x1) | PreemptionAware (0x4) | NoDmaPatching (0x8) | CancelCommandAware (0x10)
            caps.SchedulingCaps = 0x1D;
            // WDDM 2.0: VirtualAddressingSupported (0x20) | GpuMmuSupported (0x40).
            // CrossAdapterResource (0x10) is controlled by registry DWORD `EnableCrossAdapter`
            // under `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d` (default 0):
            // - 0 (default): Windows IddCx (`RdpIdd.dll`) binds RDP sessions directly to WARP
            //   (safe fallback avoiding black screens / `dwm.exe` crash retries).
            // - 1: advertises `CrossAdapterResource (0x10)` so RDP can use hardware 3D acceleration
            //   when paired with `bEnumerateHWBeforeSW = 1`.
            let mm_caps = if ENABLE_CROSS_ADAPTER.load(Ordering::Acquire) {
                0x0000_0070
            } else {
                0x0000_0060
            };
            caps.MemoryManagementCaps = [mm_caps, 0];
            caps.GpuEngineTopology.NbAsymetricProcessingNodes = 1;
            caps.WDDMVersion = DXGKDDI_WDDMv2;
            caps.PreemptionCaps = [
                D3DKMDT_GRAPHICS_PREEMPTION_DMA_BUFFER_BOUNDARY,
                D3DKMDT_COMPUTE_PREEMPTION_DMA_BUFFER_BOUNDARY,
            ];
            caps.SupportNonVGA = 1;
            caps.SupportSmoothRotation = 1;
            caps.SupportPerEngineTDR = 1;
            caps.SupportDirectFlip = 0;
            caps.SupportSurpriseRemovalInHibernation = 1;
            if (q.OutputDataSize as usize) >= size_of::<DXGK_DRIVERCAPS_WDDM2_0>() {
                caps.SupportSurpriseRemoval = 1;
            }
            STATUS_SUCCESS
        }
        query_adapter_info::NUMPOWERCOMPONENTS => {
            if q.pOutputData.is_null() || (q.OutputDataSize as usize) < size_of::<UINT>() {
                return STATUS_BUFFER_TOO_SMALL;
            }
            *(q.pOutputData as *mut UINT) = 0;
            STATUS_SUCCESS
        }
        query_adapter_info::QUERYSEGMENT3 => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < size_of::<DXGK_QUERYSEGMENTOUT3>()
            {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out = &mut *(q.pOutputData as *mut DXGK_QUERYSEGMENTOUT3);
            out.NbSegment = 2;
            out.PagingBufferSegmentId = 1;
            out.PagingBufferSize = 64 * 1024;
            out.PagingBufferPrivateDataSize = 256;
            if out.pSegmentDescriptor.is_null() {
                return STATUS_SUCCESS;
            }

            // Segment 1 (index 0): 512 MiB cache-coherent Aperture segment backed by Windows
            // system RAM MDLs (NonLocalBudgetGroup = 0x0010_0000).
            // Note: CpuVisible MUST be 0 when CpuTranslatedAddress is 0 so dxgmms2 never maps PA 0.
            let seg0 = &mut *out.pSegmentDescriptor.add(0);
            *seg0 = DXGK_SEGMENTDESCRIPTOR3::default();
            seg0.Flags = 0x1 | 0x10 | 0x0010_0000; // Aperture | CacheCoherent | NonLocalBudgetGroup
            seg0.BaseAddress = 0x1000_0000;
            seg0.CpuTranslatedAddress = 0;
            seg0.Size = 512 * 1024 * 1024;
            seg0.CommitLimit = 512 * 1024 * 1024;

            // Segment 2 (index 1): 1024 MiB Dedicated Local Video Memory segment backed by the
            // QEMU host VirGL GPU (LocalBudgetGroup = 0x0008_0000, non-Aperture, non-CpuVisible).
            // Exposes 1.0 GB Dedicated GPU Memory in DXGI and Windows Task Manager.
            let seg1 = &mut *out.pSegmentDescriptor.add(1);
            *seg1 = DXGK_SEGMENTDESCRIPTOR3::default();
            seg1.Flags = 0x0008_0000; // LocalBudgetGroup
            seg1.BaseAddress = 0x4000_0000;
            seg1.CpuTranslatedAddress = 0;
            seg1.Size = 1024 * 1024 * 1024;
            seg1.CommitLimit = 1024 * 1024 * 1024;
            STATUS_SUCCESS
        }
        query_adapter_info::QUERYSEGMENT4 => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < size_of::<DXGK_QUERYSEGMENTOUT4>()
            {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out = &mut *(q.pOutputData as *mut DXGK_QUERYSEGMENTOUT4);
            out.NbSegment = 2;
            out.PagingBufferSegmentId = 1;
            out.PagingBufferSize = 64 * 1024;
            out.PagingBufferPrivateDataSize = 256;
            if out.pSegmentDescriptor.is_null() {
                return STATUS_SUCCESS;
            }

            let stride = if out.SegmentDescriptorStride > 0 {
                out.SegmentDescriptorStride
            } else {
                size_of::<DXGK_SEGMENTDESCRIPTOR4>()
            };
            // Under WDDM 2.0, `VprReserveSize` ends at offset 92 (WDDM 2.2 places
            // `NumUEFIFrameBufferRanges` in bytes 92..96), so accept any stride >= 92.
            if stride < 92 {
                kdiag_u32(&DIAG_INIT_ERR, 0x0B00_0000 | (stride as u32));
                return STATUS_BUFFER_TOO_SMALL;
            }

            // Segment 1 (index 0): 512 MiB Aperture (NonLocalBudgetGroup)
            let base0 = out.pSegmentDescriptor;
            core::ptr::write_bytes(base0, 0, stride);
            core::ptr::write_unaligned(
                base0.add(0) as *mut UINT,
                0x1 | 0x10 | 0x0010_0000, // Aperture | CacheCoherent | NonLocalBudgetGroup
            );
            core::ptr::write_unaligned(base0.add(8) as *mut PHYSICAL_ADDRESS, 0x1000_0000);
            core::ptr::write_unaligned(base0.add(16) as *mut SIZE_T, 512 * 1024 * 1024);
            core::ptr::write_unaligned(base0.add(24) as *mut SIZE_T, 512 * 1024 * 1024);
            core::ptr::write_unaligned(base0.add(40) as *mut PHYSICAL_ADDRESS, 0);

            // Segment 2 (index 1): 1024 MiB Dedicated Local Video Memory (LocalBudgetGroup)
            let base1 = out.pSegmentDescriptor.add(stride);
            core::ptr::write_bytes(base1, 0, stride);
            core::ptr::write_unaligned(
                base1.add(0) as *mut UINT,
                0x0008_0000, // LocalBudgetGroup (non-Aperture, non-CpuVisible)
            );
            core::ptr::write_unaligned(base1.add(8) as *mut PHYSICAL_ADDRESS, 0x4000_0000);
            core::ptr::write_unaligned(base1.add(16) as *mut SIZE_T, 1024 * 1024 * 1024);
            core::ptr::write_unaligned(base1.add(24) as *mut SIZE_T, 1024 * 1024 * 1024);
            core::ptr::write_unaligned(base1.add(40) as *mut PHYSICAL_ADDRESS, 0);
            STATUS_SUCCESS
        }
        query_adapter_info::GPUMMUCAPS => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < size_of::<DXGK_GPUMMUCAPS>()
            {
                kdiag_u32(&DIAG_INIT_ERR, 0x0D00_0000 | q.OutputDataSize);
                return STATUS_BUFFER_TOO_SMALL;
            }
            core::ptr::write_bytes(q.pOutputData as *mut u8, 0, q.OutputDataSize as usize);
            let out = &mut *(q.pOutputData as *mut DXGK_GPUMMUCAPS);
            // ReadOnly | NoExecute | ZeroInPte | CacheCoherent (standard 4KB 3-level 39-bit GpuMmu)
            out.Flags = 0x1 | 0x2 | 0x4 | 0x10;
            out.PageTableUpdateMode = 0; // DXGK_PAGETABLEUPDATE_CPU_VIRTUAL
            out.VirtualAddressBitCount = 39; // 12 (4KB page) + 9 + 9 + 9 = 39 bits (512 GiB)
            out.LeafPageTableSizeFor64KPagesInBytes = 0;
            out.PageTableLevelCount = 3;
            out.LegacyBehaviors = 0;
            STATUS_SUCCESS
        }
        query_adapter_info::PAGETABLELEVELDESC => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < size_of::<DXGK_PAGE_TABLE_LEVEL_DESC>()
            {
                kdiag_u32(&DIAG_INIT_ERR, 0x0E00_0000 | q.OutputDataSize);
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out = &mut *(q.pOutputData as *mut DXGK_PAGE_TABLE_LEVEL_DESC);
            out.PageTableIndexBitCount = 9; // 512 entries * 8 bytes = 4096 bytes per level
            out.PageTableSegmentId = 0; // System memory (required for CPU_VIRTUAL updates)
            out.PagingProcessPageTableSegmentId = 0; // System memory
            out.PageTableSizeInBytes = 4096;
            out.PageTableAlignmentInBytes = 4096;
            STATUS_SUCCESS
        }
        query_adapter_info::PHYSICALADAPTERCAPS => {
            let sz_hi = (q.OutputDataSize & 0xFFFF) << 16;
            let combined = adapter.qai_sizes.fetch_or(sz_hi, Ordering::AcqRel) | sz_hi;
            kdiag_u32(&DIAG_QAI_SZ, combined);
            // WDDM 2.0 `dxgkrnl` passes `offsetof(DXGK_PHYSICALADAPTERCAPS, VPRPagingNode) == 20`
            // bytes (without C's 4-byte tail alignment padding), so write fields directly to 0..20.
            if q.pOutputData.is_null() || (q.OutputDataSize as usize) < 20 {
                kdiag_u32(&DIAG_INIT_ERR, 0x0F00_0000 | q.OutputDataSize);
                return STATUS_BUFFER_TOO_SMALL;
            }
            let base = q.pOutputData as *mut u8;
            let incoming_handle = core::ptr::read_unaligned(base.add(8) as *const HANDLE);
            if !incoming_handle.is_null() {
                record_ddi_bit(adapter, 1 << 8);
            }
            core::ptr::write_bytes(base, 0, q.OutputDataSize as usize);
            core::ptr::write_unaligned(base.add(0) as *mut u16, 1); // NumExecutionNodes = 1
            core::ptr::write_unaligned(base.add(2) as *mut u16, 0); // PagingNodeIndex = 0
            core::ptr::write_unaligned(
                base.add(8) as *mut HANDLE,
                if !incoming_handle.is_null() {
                    incoming_handle
                } else {
                    adapter.dxgk_interface.DeviceHandle
                },
            ); // DxgkPhysicalAdapterHandle
            core::ptr::write_unaligned(base.add(16) as *mut UINT, 0x2); // Flags: GpuMmuSupported = 1
            STATUS_SUCCESS
        }
        query_adapter_info::DISPLAY_DRIVERCAPS_EXTENSION => {
            if q.pOutputData.is_null() || q.OutputDataSize < 4 {
                return STATUS_BUFFER_TOO_SMALL;
            }
            core::ptr::write_bytes(q.pOutputData as *mut u8, 0, q.OutputDataSize as usize);
            STATUS_SUCCESS
        }
        query_adapter_info::DEVICE_TYPE_CAPS => {
            if q.pOutputData.is_null() || q.OutputDataSize < 4 {
                return STATUS_BUFFER_TOO_SMALL;
            }
            core::ptr::write_bytes(q.pOutputData as *mut u8, 0, q.OutputDataSize as usize);
            // DXGK_DEVICE_TYPE_CAPS: Discrete = 1 (matches 1 GiB dedicated local video segment).
            *(q.pOutputData as *mut UINT) = 0x1;
            STATUS_SUCCESS
        }
        query_adapter_info::WDDMDEVICECAPS => {
            if q.pOutputData.is_null() || q.OutputDataSize < 4 {
                return STATUS_BUFFER_TOO_SMALL;
            }
            core::ptr::write_bytes(q.pOutputData as *mut u8, 0, q.OutputDataSize as usize);
            // DXGK_WDDMDEVICECAPS::WDDMVersion (queried by Windows 11 dxgkrnl before StartDevice).
            *(q.pOutputData as *mut UINT) = DXGKDDI_WDDMv2;
            STATUS_SUCCESS
        }
        _ => STATUS_NOT_SUPPORTED,
    }
}

unsafe extern "system" fn ddi_calibrate_gpu_clock(
    _h_adapter: HANDLE,
    _node_ordinal: UINT,
    _engine_ordinal: UINT,
    clock_calibration: *mut DXGKARG_CALIBRATEGPUCLOCK,
) -> NTSTATUS {
    if clock_calibration.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut freq: LARGE_INTEGER = 0;
    let now = KeQueryPerformanceCounter(&mut freq);
    let out = &mut *clock_calibration;
    out.GpuFrequency = if freq > 0 { freq as ULONGLONG } else { 10_000_000 };
    out.GpuClockCounter = if now > 0 { now as ULONGLONG } else { 0 };
    out.CpuClockCounter = if now > 0 { now as ULONGLONG } else { 0 };
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_stable_power_state(_h_adapter: HANDLE, _args: PCVOID) {}

unsafe extern "system" fn ddi_format_history_buffer(_h_context: HANDLE, _args: PVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_map_cpu_host_aperture(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_unmap_cpu_host_aperture(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_render_gdi(_h_context: HANDLE, _args: PVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_get_node_metadata(
    h_adapter: HANDLE,
    node_ordinal_and_adapter_index: UINT,
    node_metadata: *mut DXGK_NODEMETADATA,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        record_ddi_bit(&*(h_adapter as *const ViogpuAdapter), 1 << 0);
    }
    if node_metadata.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let node_ordinal = node_ordinal_and_adapter_index & 0xFFFF;
    let mut meta: DXGK_NODEMETADATA = core::mem::zeroed();
    let name: &[u8] = if node_ordinal == 0 {
        meta.EngineType = DXGK_ENGINE_TYPE_3D;
        b"VirtIO-GPU 3D"
    } else {
        meta.EngineType = DXGK_ENGINE_TYPE_COPY;
        b"VirtIO-GPU Copy"
    };
    meta.GpuMmuSupported = 1;
    for (i, &b) in name.iter().enumerate().take(31) {
        meta.FriendlyName[i] = b as u16;
    }
    core::ptr::write_unaligned(node_metadata, meta);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_process(
    h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEPROCESS,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        record_ddi_bit(&*(h_adapter as *const ViogpuAdapter), 1 << 3);
    }
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let proc_obj = Box::new(ViogpuProcess {
        dxgk_process: (*args).hDxgkProcess,
        default_ctx_id: 0,
    });
    (*args).hKmdProcess = Box::into_raw(proc_obj) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_process(
    _h_adapter: HANDLE,
    h_kmd_process: HANDLE,
) -> NTSTATUS {
    if !h_kmd_process.is_null() {
        let _ = Box::from_raw(h_kmd_process as *mut ViogpuProcess);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_device(
    h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEDEVICE,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 4);
    // 3D contexts are created lazily via `DxgkDdiCreateContext` (with VIOGPU_ABI_MAGIC) or Escape.
    let dev = Box::new(ViogpuDeviceHandle {
        adapter: adapter as *mut ViogpuAdapter,
        dxgk_device: (*args).hDevice,
        virtio_ctx_id: 0,
        owned_escape_ctxs: alloc::vec::Vec::new(),
        owned_escape_resources: BTreeSet::new(),
    });
    (*args).hDevice = Box::into_raw(dev) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_device(h_device: HANDLE) -> NTSTATUS {
    if h_device.is_null() {
        return STATUS_SUCCESS;
    }
    let dev = Box::from_raw(h_device as *mut ViogpuDeviceHandle);
    if !dev.adapter.is_null() {
        let adapter = &mut *dev.adapter;
        // Reclaim any non-WDDM-owned resources created via Escape on this device if the
        // process crashed or exited without calling `DestroyResource`, waiting cooperatively
        // between batches so crash cleanup of many resources never overflows `controlq`.
        for res_id in dev.owned_escape_resources {
            if !wait_for_controlq_space(adapter, 1000) {
                return STATUS_SUCCESS;
            }
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let should_destroy = gpu
                    .resources
                    .get(&res_id)
                    .map_or(false, |r| !r.kmd_alloc_owned);
                if should_destroy {
                    let _ = gpu.destroy_resource(res_id);
                }
            }
        }
        // Reclaim any VirGL contexts created via Escape on this device.
        for ctx_id in dev.owned_escape_ctxs {
            if !wait_for_controlq_space(adapter, 1000) {
                return STATUS_SUCCESS;
            }
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                if gpu.contexts.contains_key(&ctx_id) {
                    let _ = gpu.destroy_context(ctx_id);
                }
            }
        }
        if dev.virtio_ctx_id != 0 && wait_for_controlq_space(adapter, 1000) {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                if gpu.contexts.contains_key(&dev.virtio_ctx_id) {
                    let _ = gpu.destroy_context(dev.virtio_ctx_id);
                }
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_context(
    h_device: HANDLE,
    args: *mut DXGKARG_CREATECONTEXT,
) -> NTSTATUS {
    if h_device.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let dev = &mut *(h_device as *mut ViogpuDeviceHandle);
    let adapter = &mut *dev.adapter;
    record_ddi_bit(adapter, 1 << 5);
    let create = &mut *args;

    let mut requested_3d_ctx = false;
    let mut capset_id = 0u32;
    let mut name_buf = [0u8; 32];
    let mut name_len = 0usize;
    if !create.pPrivateDriverData.is_null()
        && (create.PrivateDriverDataSize as usize) >= size_of::<ViogpuContextPrivateData>()
    {
        let priv_data =
            core::ptr::read_unaligned(create.pPrivateDriverData as *const ViogpuContextPrivateData);
        if priv_data.magic == VIOGPU_ABI_MAGIC {
            requested_3d_ctx = true;
            capset_id = priv_data.capset_id;
            name_buf = priv_data.debug_name;
            name_len = name_buf.iter().position(|&b| b == 0).unwrap_or(32);
        }
    }

    let virtio_ctx_id = if requested_3d_ctx {
        let ctx_name = core::str::from_utf8(&name_buf[..name_len]).unwrap_or("wddm-ctx");
        let _ = wait_for_controlq_space(adapter, 2000);
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) if gpu.supports_virgl() => {
                let effective = if capset_id == 0 {
                    gpu.preferred_3d_capset()
                } else {
                    capset_id
                };
                gpu.create_context(effective, ctx_name)
                    .unwrap_or(dev.virtio_ctx_id)
            }
            _ => dev.virtio_ctx_id,
        }
    } else {
        dev.virtio_ctx_id
    };

    create.ContextInfo.DmaBufferSize = 64 * 1024;
    create.ContextInfo.DmaBufferSegmentSet = 1;
    create.ContextInfo.DmaBufferPrivateDataSize = 4096;
    create.ContextInfo.AllocationListSize = 64;
    create.ContextInfo.PatchLocationListSize = 64;
    create.ContextInfo.Caps = 0x1; // NoPatchingRequired

    let ctx = Box::new(ViogpuContextHandle {
        device: dev as *mut ViogpuDeviceHandle,
        node_ordinal: create.NodeOrdinal,
        virtio_ctx_id,
    });
    create.hContext = Box::into_raw(ctx) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_context(h_context: HANDLE) -> NTSTATUS {
    if h_context.is_null() {
        return STATUS_SUCCESS;
    }
    let ctx = Box::from_raw(h_context as *mut ViogpuContextHandle);
    if !ctx.device.is_null() {
        let dev = &*ctx.device;
        if ctx.virtio_ctx_id != 0 && ctx.virtio_ctx_id != dev.virtio_ctx_id && !dev.adapter.is_null() {
            let adapter = &mut *dev.adapter;
            let _ = wait_for_controlq_space(adapter, 1000);
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.destroy_context(ctx.virtio_ctx_id);
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_allocation(
    h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEALLOCATION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 7);
    record_last_ddi_once(adapter, 1 << 0, 0x0001_0003);
    let ca = &mut *args;
    let num_allocs = ca.NumAllocations as usize;

    // Roll back already-created allocations (`0..created_count`) if a subsequent entry fails
    // so neither `ViogpuAllocationHandle` kernel pool boxes nor newly created host resources leak,
    // without prematurely destroying pre-existing UMD-adopted `host_res_id`s.
    let mut newly_created_mask: u64 = 0;
    let rollback_allocs = |adapter: &mut ViogpuAdapter,
                           ca: &mut DXGKARG_CREATEALLOCATION,
                           created_count: usize,
                           owned_mask: u64| {
        for j in 0..created_count {
            let prev_info = &mut *ca.pAllocationInfo.add(j);
            let h_alloc = prev_info.hAllocation;
            if !h_alloc.is_null() {
                prev_info.hAllocation = core::ptr::null_mut();
                let alloc = Box::from_raw(h_alloc as *mut ViogpuAllocationHandle);
                let destroy_host = j >= 64 || (owned_mask & (1u64 << j)) != 0;
                if destroy_host {
                    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                    if let Some(gpu) = adapter.gpu.as_mut() {
                        let _ = gpu.destroy_resource(alloc.host_res_id);
                    }
                }
            }
        }
    };

    for i in 0..num_allocs {
        let info = &mut *ca.pAllocationInfo.add(i);
        let mut priv_data = ViogpuAllocationPrivateData::default();
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize) >= size_of::<ViogpuAllocationPrivateData>()
        {
            let candidate = core::ptr::read_unaligned(
                info.pPrivateDriverData as *const ViogpuAllocationPrivateData,
            );
            if candidate.magic == VIOGPU_ABI_MAGIC {
                priv_data = candidate;
            }
        }

        let width = priv_data.width.max(1);
        let height = priv_data.height.max(1);
        let depth = priv_data.depth.max(1);
        let byte_size = if priv_data.byte_size > 0 {
            priv_data.byte_size as usize
        } else {
            (width as usize) * (height as usize) * 4
        };

        if !wait_for_controlq_space(adapter, 2000) {
            rollback_allocs(adapter, ca, i, newly_created_mask);
            return STATUS_DEVICE_REMOVED;
        }
        let mut need_passive_backing = false;
        let (host_res_id, actual_is_3d, actual_is_blob, was_adopted) = {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    let mut created_id = 0u32;
                    let mut used_3d = false;
                    let mut used_blob = false;
                    let mut adopted = false;

                    // If the UMD already created a VirtIO-GPU 3D/blob resource via Escape and is
                    // registering it as a shareable/presentable WDDM allocation (`pfnAllocateCb`),
                    // adopt the existing host resource so KMD ref-counted destruction owns its
                    // lifetime across all processes that open the shared handle (`OpenResource`).
                    if priv_data.host_res_id != 0 {
                        if let Some(existing) = gpu.resources.get(&priv_data.host_res_id) {
                            created_id = existing.res_id;
                            used_3d = existing.is_3d;
                            used_blob = existing.is_blob;
                            adopted = true;
                        }
                    }

                    if created_id == 0 && priv_data.is_blob != 0 && gpu.supports_blob() {
                        if let Ok(id) = gpu.create_blob(
                            priv_data.ctx_id,
                            priv_data.blob_mem,
                            priv_data.blob_flags,
                            priv_data.blob_id,
                            byte_size as u64,
                        ) {
                            created_id = id;
                            used_blob = true;
                            used_3d = true;
                        }
                    } else if created_id == 0 && priv_data.is_3d != 0 && gpu.supports_virgl() {
                        let virtio_res_flags = priv_data.flags
                            & !(alloc_flags::DEDICATED_VRAM | alloc_flags::EMULATED_A8_AS_RGBA8);
                        if let Ok(id) = gpu.create_resource_3d(
                            priv_data.ctx_id,
                            priv_data.target,
                            priv_data.pipe_format,
                            priv_data.bind_flags,
                            width,
                            height,
                            depth,
                            priv_data.array_size.max(1),
                            priv_data.mip_levels.saturating_sub(1),
                            priv_data.sample_count,
                            virtio_res_flags,
                        ) {
                            created_id = id;
                            used_3d = true;
                        }
                    }

                    // Always fall back to a standard 2D scanout resource if 3D/blob creation was
                    // not requested or was rejected by the host renderer, so primary/GDI/boot
                    // allocations never fail with STATUS_GRAPHICS_NO_VIDEO_MEMORY.
                    if created_id == 0 {
                        let fmt_2d = if priv_data.pipe_format == 0 || priv_data.pipe_format > 4 {
                            1 // B8G8R8A8_UNORM
                        } else {
                            priv_data.pipe_format
                        };
                        created_id = gpu.create_resource_2d(fmt_2d, width, height).unwrap_or(0);
                        if created_id != 0 && priv_data.is_primary != 0 {
                            // Defer guest DMA backing allocation until after releasing `adapter.lock`
                            // so contiguous allocations run cleanly at `PASSIVE_LEVEL`.
                            need_passive_backing = true;
                        }
                    }

                    if created_id != 0 {
                        if let Some(r) = gpu.resources.get_mut(&created_id) {
                            r.kmd_alloc_owned = true;
                            if r.backing.is_empty() && (byte_size as u64) > r.byte_size {
                                r.byte_size = byte_size as u64;
                            }
                        }
                    }

                    (created_id, used_3d, used_blob, adopted)
                }
                None => {
                    drop(_guard);
                    rollback_allocs(adapter, ca, i, newly_created_mask);
                    return STATUS_DEVICE_REMOVED;
                }
            }
        };

        if host_res_id == 0 {
            rollback_allocs(adapter, ca, i, newly_created_mask);
            return STATUS_GRAPHICS_NO_VIDEO_MEMORY;
        }
        if need_passive_backing {
            let _ = ensure_resource_backing_passive(adapter, host_res_id);
        }
        if !was_adopted && i < 64 {
            newly_created_mask |= 1u64 << i;
        }

        priv_data.host_res_id = host_res_id;
        priv_data.is_3d = u32::from(actual_is_3d);
        priv_data.is_blob = u32::from(actual_is_blob);
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize) >= size_of::<ViogpuAllocationPrivateData>()
        {
            core::ptr::write_unaligned(
                info.pPrivateDriverData as *mut ViogpuAllocationPrivateData,
                priv_data,
            );
        }

        info.Alignment = 4096;
        info.Size = (byte_size + 4095) & !4095;
        info.PitchAlignedSize = info.Size;

        let use_dedicated_vram = priv_data.is_primary == 0
            && (priv_data.flags & alloc_flags::DEDICATED_VRAM) != 0;
        if use_dedicated_vram {
            // Segment 2: 1024 MiB Dedicated Local VRAM (non-CpuVisible).
            // Evicts to Segment 1 (Aperture) when overcommitted, and counts toward Windows
            // Task Manager's live "Dedicated GPU memory usage".
            info.SupportedReadSegmentSet = 0x3;
            info.SupportedWriteSegmentSet = 0x3;
            info.EvictionSegmentSet = 0x1;
            info.PreferredSegment = 2;
            info.Flags = 0;
        } else {
            // Segment 1: 512 MiB Aperture (CpuVisible ONLY: never set Cached (0x4) without
            // a CPU-visible cached aperture BAR, otherwise dxgmms2 stalls boot primaries).
            info.SupportedReadSegmentSet = 0x1;
            info.SupportedWriteSegmentSet = 0x1;
            info.EvictionSegmentSet = 0x1;
            info.PreferredSegment = 1;
            info.Flags = 0x1;
        }

        let alloc = Box::new(ViogpuAllocationHandle {
            host_res_id,
            width,
            height,
            depth,
            pipe_format: priv_data.pipe_format,
            pitch: priv_data.pitch.max(width * 4),
            byte_size: info.Size,
            is_primary: priv_data.is_primary != 0,
            is_3d: actual_is_3d,
            is_blob: actual_is_blob,
        });
        info.hAllocation = Box::into_raw(alloc) as HANDLE;
    }

    record_last_ddi_once(adapter, 1 << 1, 0x0002_0003);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_allocation(
    h_adapter: HANDLE,
    args: *const DXGKARG_DESTROYALLOCATION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 14);
    record_last_ddi_once(adapter, 1 << 2, 0x0001_0004);
    let da = &*args;
    for i in 0..(da.NumAllocations as usize) {
        let h_alloc = *da.pAllocationList.add(i);
        if !h_alloc.is_null() {
            let alloc = Box::from_raw(h_alloc as *mut ViogpuAllocationHandle);
            let _ = wait_for_controlq_space(adapter, 1500);
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.destroy_resource(alloc.host_res_id);
            }
        }
    }
    record_last_ddi_once(adapter, 1 << 3, 0x0002_0004);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_describe_allocation(
    _h_adapter: HANDLE,
    args: *mut DXGKARG_DESCRIBEALLOCATION,
) -> NTSTATUS {
    if args.is_null() || (*args).hAllocation.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let alloc = &*((*args).hAllocation as *const ViogpuAllocationHandle);
    (*args).Width = alloc.width;
    (*args).Height = alloc.height;
    (*args).Format = match alloc.pipe_format {
        67 => 32, // PIPE_FORMAT_R8G8B8A8_UNORM -> D3DDDIFMT_A8B8G8R8
        _ => D3DDDIFMT_A8R8G8B8,
    };
    (*args).RefreshRate = [60, 1];
    STATUS_SUCCESS
}

fn d3dddifmt_bpp(fmt: UINT) -> u32 {
    match fmt {
        28 | 41 | 50 => 1,         // A8, P8, L8
        23 | 24 | 25 | 26 | 51 => 2, // R5G6B5, X1R5G5B5, A1R5G5B5, A4R4G4B4, A8L8
        113 | 114 | 115 => 8,      // A16B16G16R16F, G32R32F, etc.
        116 => 16,                 // A32B32G32R32F
        _ => 4,                    // A8R8G8B8 / X8R8G8B8 / A8B8G8R8 / A2R10G10B10
    }
}

unsafe extern "system" fn ddi_get_standard_allocation_driver_data(
    h_adapter: HANDLE,
    args: PVOID,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        record_ddi_bit(&*(h_adapter as *const ViogpuAdapter), 1 << 6);
    }
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let std_alloc = &mut *(args as *mut DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA);
    std_alloc.ResourcePrivateDriverDataSize = 0;

    let mut width = 1u32;
    let mut height = 1u32;
    let mut bpp = 4u32;
    let mut is_primary = false;

    if !std_alloc.pCreateStandardAllocationData.is_null() {
        match std_alloc.StandardAllocationType {
            D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE => {
                let info = &*(std_alloc.pCreateStandardAllocationData
                    as *const D3DKMDT_SHAREDPRIMARYSURFACEDATA);
                width = info.Width.max(1);
                height = info.Height.max(1);
                bpp = d3dddifmt_bpp(info.Format);
                is_primary = true;
            }
            D3DKMDT_STANDARDALLOCATION_SHADOWSURFACE => {
                let info = &mut *(std_alloc.pCreateStandardAllocationData
                    as *mut D3DKMDT_SHADOWSURFACEDATA);
                width = info.Width.max(1);
                height = info.Height.max(1);
                bpp = d3dddifmt_bpp(info.Format);
                if info.Pitch == 0 {
                    info.Pitch = width.saturating_mul(bpp);
                }
            }
            D3DKMDT_STANDARDALLOCATION_STAGINGSURFACE => {
                let info = &mut *(std_alloc.pCreateStandardAllocationData
                    as *mut D3DKMDT_STAGINGSURFACEDATA);
                width = info.Width.max(1);
                height = info.Height.max(1);
                if info.Pitch == 0 {
                    info.Pitch = width.saturating_mul(4);
                }
            }
            D3DKMDT_STANDARDALLOCATION_GDISURFACE => {
                let info = &mut *(std_alloc.pCreateStandardAllocationData
                    as *mut D3DKMDT_GDISURFACEDATA);
                width = info.Width.max(1);
                height = info.Height.max(1);
                bpp = d3dddifmt_bpp(info.Format);
                if info.Pitch == 0 {
                    info.Pitch = width.saturating_mul(bpp);
                }
            }
            _ => {
                let info = &*(std_alloc.pCreateStandardAllocationData
                    as *const D3DKMDT_SHAREDPRIMARYSURFACEDATA);
                width = info.Width.max(1);
                height = info.Height.max(1);
            }
        }
    }

    let required = size_of::<ViogpuAllocationPrivateData>() as u32;
    if std_alloc.pAllocationPrivateDriverData.is_null() {
        std_alloc.AllocationPrivateDriverDataSize = required;
        return STATUS_SUCCESS;
    }
    if std_alloc.AllocationPrivateDriverDataSize < required {
        std_alloc.AllocationPrivateDriverDataSize = required;
        return STATUS_BUFFER_TOO_SMALL;
    }

    let mut priv_data = ViogpuAllocationPrivateData::default();
    priv_data.width = width;
    priv_data.height = height;
    priv_data.pitch = width.saturating_mul(bpp);
    priv_data.byte_size = (priv_data.pitch as u64).saturating_mul(height as u64);
    priv_data.is_primary = u32::from(is_primary);

    core::ptr::write_unaligned(
        std_alloc.pAllocationPrivateDriverData as *mut ViogpuAllocationPrivateData,
        priv_data,
    );
    std_alloc.AllocationPrivateDriverDataSize = required;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_open_allocation(
    _h_device: HANDLE,
    args: *const DXGKARG_OPENALLOCATION,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let oa = &*args;
    for i in 0..(oa.NumAllocations as usize) {
        let entry = &mut *oa.pOpenAllocation.add(i);
        entry.hDeviceSpecificAllocation = entry.hAllocation;
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_close_allocation(_h_device: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_acquire_swizzling_range(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_release_swizzling_range(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_build_paging_buffer(
    h_adapter: HANDLE,
    args: *mut DXGKARG_BUILDPAGINGBUFFER,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        mark_ddi_bit_atomic(&*(h_adapter as *const ViogpuAdapter), 1 << 22);
    }
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let bp = &*args;
    // WDDM 2.0 paging operations (`UPDATE_PAGE_TABLE`, `FLUSH_TLB`, `MAP_APERTURE_SEGMENT`,
    // `UNMAP_APERTURE_SEGMENT`, `TRANSFER`, `VIRTUAL_TRANSFER`, `FILL`, `VIRTUAL_FILL`,
    // `NOTIFY_RESIDENCY`, `SIGNAL_MONITORED_FENCE`) succeed with zero extra DMA bytes because
    // VirtIO-GPU manages host resource backing pages directly and page tables use CPU_VIRTUAL mode.
    match bp.Operation {
        paging_op::TRANSFER
        | paging_op::FILL
        | paging_op::DISCARD_CONTENT
        | paging_op::READ_PHYSICAL
        | paging_op::WRITE_PHYSICAL
        | paging_op::MAP_APERTURE_SEGMENT
        | paging_op::UNMAP_APERTURE_SEGMENT
        | paging_op::SPECIAL_LOCK_TRANSFER
        | paging_op::VIRTUAL_TRANSFER
        | paging_op::VIRTUAL_FILL
        | paging_op::INIT_CONTEXT_RESOURCE
        | paging_op::UPDATE_PAGE_TABLE
        | paging_op::FLUSH_TLB
        | paging_op::UPDATE_CONTEXT_ALLOCATION
        | paging_op::COPY_PAGE_TABLE_ENTRIES
        | paging_op::NOTIFY_RESIDENCY
        | paging_op::SIGNAL_MONITORED_FENCE => STATUS_SUCCESS,
        _ => STATUS_SUCCESS,
    }
}

unsafe extern "system" fn ddi_render(
    _h_context: HANDLE,
    args: *mut DXGKARG_RENDER,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let r = &mut *args;
    if r.CommandLength == 0 || r.pCommand.is_null() || r.pDmaBuffer.is_null() {
        return STATUS_SUCCESS;
    }
    if r.CommandLength > r.DmaSize {
        return STATUS_GRAPHICS_NO_VIDEO_MEMORY;
    }
    core::ptr::copy_nonoverlapping(
        r.pCommand as *const u8,
        r.pDmaBuffer as *mut u8,
        r.CommandLength as usize,
    );
    r.pDmaBuffer = (r.pDmaBuffer as *mut u8).add(r.CommandLength as usize) as PVOID;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_patch(_h_adapter: HANDLE, _args: *const DXGKARG_PATCH) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_submit_command(
    h_adapter: HANDLE,
    args: *const DXGKARG_SUBMITCOMMAND,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    mark_ddi_bit_atomic(adapter, 1 << 17);
    let sub = &*args;

    let default_ctx_id = if !sub.hContext.is_null() {
        (*(sub.hContext as *const ViogpuContextHandle)).virtio_ctx_id
    } else {
        0
    };

    let start = sub.DmaBufferSubmissionStartOffset as usize;
    let end = sub.DmaBufferSubmissionEndOffset as usize;
    let mut dispatched_to_hw = false;

    {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if end > start && sub.DmaBufferVirtualAddress != 0 {
            let dma_ptr = (sub.DmaBufferVirtualAddress as *const u8).add(start);
            let dma_slice = core::slice::from_raw_parts(dma_ptr, end - start);
            if let Some(gpu) = adapter.gpu.as_mut() {
                if let Ok(Some(_fence)) =
                    gpu.execute_dma_buffer(default_ctx_id, dma_slice, sub.SubmissionFenceId)
                {
                    dispatched_to_hw = true;
                }
            }
        }
        adapter
            .last_submitted_fence
            .store(sub.SubmissionFenceId, Ordering::Release);
        if !dispatched_to_hw {
            let cur_pf = adapter.pending_fence_id.load(Ordering::Acquire);
            if !adapter.pending_fence_dirty.load(Ordering::Acquire)
                || fence_is_newer(sub.SubmissionFenceId, cur_pf)
            {
                adapter
                    .pending_node_ordinal
                    .store(sub.NodeOrdinal, Ordering::Release);
                adapter
                    .pending_engine_ordinal
                    .store(sub.EngineOrdinal, Ordering::Release);
                adapter
                    .pending_fence_id
                    .store(sub.SubmissionFenceId, Ordering::Release);
                adapter.pending_fence_dirty.store(true, Ordering::Release);
            }
        }
    }

    // If this submission was a paging/no-op DMA packet with no VirtIO command emitted,
    // defer completion to `DxgkDdiDpcRoutine` via `DxgkCbQueueDpc` — NEVER call
    // `DxgkCbNotifyDpc` synchronously inside `DxgkDdiSubmitCommand` (deadlocks `VidSch` lock).
    if !dispatched_to_hw {
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }

    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_get_root_page_table_size(
    _h_adapter: HANDLE,
    args: *mut DXGKARG_GETROOTPAGETABLESIZE,
) -> SIZE_T {
    if args.is_null() {
        return 4096;
    }
    let ptes = ((*args).NumberOfPte as usize).max(1);
    let raw_bytes = ptes.saturating_mul(8);
    (raw_bytes + 4095) & !4095
}

unsafe extern "system" fn ddi_set_root_page_table(
    _h_adapter: HANDLE,
    _args: *const DXGKARG_SETROOTPAGETABLE,
) {
}

unsafe extern "system" fn ddi_submit_command_virtual(
    h_adapter: HANDLE,
    args: *const DXGKARG_SUBMITCOMMANDVIRTUAL,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    mark_ddi_bit_atomic(adapter, 1 << 18);
    let sub = &*args;

    // Handle WDDM 2.0 virtual 3D command packets submitted via `pfnSubmitCommandCb`:
    //   1. `INLINE_VIRGL_STREAM`: submit the VirGL 3D payload directly to QEMU `controlq`
    //      tagged with `Some(sub.SubmissionFenceId)` so `VidSch` measures actual host GPU
    //      execution time from `DxgkDdiSubmitCommandVirtual` -> VirtIO IRQ -> `DMA_COMPLETED`
    //      (lighting up Task Manager's 3D Engine % graph in real time!).
    //   2. Fence-linked large stream (`virtio_fence_id != 0`): attach `sub.SubmissionFenceId`
    //      to the already in-flight VirtIO fence submitted via `DxgkDdiEscape(Submit3d)`.
    let mut linked_to_hw = false;
    let mut latest_hw_wddm_fence = 0u32;
    let priv_len = (sub.DmaBufferUmdPrivateDataSize as usize)
        .max(sub.DmaBufferPrivateDataSize as usize);
    let submit_priv_opt = if !sub.pDmaBufferPrivateData.is_null()
        && priv_len >= size_of::<ViogpuSubmitPrivateData>()
    {
        let p = core::ptr::read_unaligned(
            sub.pDmaBufferPrivateData as *const ViogpuSubmitPrivateData,
        );
        if p.magic == VIOGPU_ABI_MAGIC {
            Some(p)
        } else {
            None
        }
    } else {
        None
    };

    {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if let Some(submit_priv) = submit_priv_opt {
            let hdr_sz = size_of::<ViogpuSubmitPrivateData>();
            let cmd_len = submit_priv.cmd_bytes as usize;
            if (submit_priv.flags & submit_flags::INLINE_VIRGL_STREAM) != 0
                && cmd_len > 0
                && hdr_sz.saturating_add(cmd_len) <= priv_len
            {
                let payload = core::slice::from_raw_parts(
                    (sub.pDmaBufferPrivateData as *const u8).add(hdr_sz),
                    cmd_len,
                );
                if let Some(gpu) = adapter.gpu.as_mut() {
                    if gpu
                        .submit_3d(submit_priv.ctx_id, payload, 0, Some(sub.SubmissionFenceId))
                        .is_ok()
                    {
                        linked_to_hw = true;
                    }
                    adapter
                        .last_completed_virtio_fence
                        .store(gpu.last_completed_fence, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                }
            } else if submit_priv.virtio_fence_id != 0 {
                if let Some(gpu) = adapter.gpu.as_mut() {
                    linked_to_hw = gpu.attach_wddm_fence_to_in_flight(
                        submit_priv.virtio_fence_id,
                        sub.SubmissionFenceId,
                    );
                    adapter
                        .last_completed_virtio_fence
                        .store(gpu.last_completed_fence, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                }
            }
        }
        adapter
            .last_submitted_fence
            .store(sub.SubmissionFenceId, Ordering::Release);
        if !linked_to_hw {
            let cur_pf = adapter.pending_fence_id.load(Ordering::Acquire);
            if !adapter.pending_fence_dirty.load(Ordering::Acquire)
                || fence_is_newer(sub.SubmissionFenceId, cur_pf)
            {
                adapter
                    .pending_node_ordinal
                    .store(sub.NodeOrdinal, Ordering::Release);
                adapter
                    .pending_engine_ordinal
                    .store(sub.EngineOrdinal, Ordering::Release);
                adapter
                    .pending_fence_id
                    .store(sub.SubmissionFenceId, Ordering::Release);
                adapter.pending_fence_dirty.store(true, Ordering::Release);
            }
        }
    }

    if !linked_to_hw {
        // Defer virtual paging / already-completed DMA fence notification to `DxgkDdiDpcRoutine`
        // via `DxgkCbQueueDpc` so `DxgkCbNotifyDpc` is NEVER invoked re-entrantly while
        // `dxgmms2`/`VidSch` holds its lock.
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    } else if latest_hw_wddm_fence != 0 {
        // If `send_control_async_fenced` drained earlier completed VirtIO descriptors while
        // submitting this packet, queue a DPC immediately so `VidSch` gets notified promptly.
        let prev = adapter.last_completed_fence.load(Ordering::Acquire);
        if prev == 0 || (latest_hw_wddm_fence.wrapping_sub(prev) as i32) > 0 {
            if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
                queue_dpc(adapter.dxgk_interface.DeviceHandle);
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_preempt_command(
    h_adapter: HANDLE,
    args: *const DXGKARG_PREEMPTCOMMAND,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let p = &*args;
    {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        adapter
            .pending_preempt_fence_id
            .store(p.PreemptionFenceId, Ordering::Release);
        adapter
            .pending_preempt_node
            .store(p.NodeOrdinal, Ordering::Release);
        adapter
            .pending_preempt_engine
            .store(p.EngineOrdinal, Ordering::Release);
        adapter.pending_preempt_start_qpc.store(
            KeQueryPerformanceCounter(core::ptr::null_mut()) as u64,
            Ordering::Release,
        );
        adapter.pending_preempt_dirty.store(true, Ordering::Release);
    }
    if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
        queue_dpc(adapter.dxgk_interface.DeviceHandle);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_cancel_command(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_present(h_context: HANDLE, _args: *mut DXGKARG_PRESENT) -> NTSTATUS {
    if !h_context.is_null() {
        let ctx = &*(h_context as *const ViogpuContextHandle);
        if !ctx.device.is_null() {
            let dev = &*ctx.device;
            if !dev.adapter.is_null() {
                record_ddi_bit(&*dev.adapter, 1 << 11);
            }
        }
    }
    STATUS_SUCCESS
}

/// Interrupt-driven `PASSIVE_LEVEL` VirtIO fence waiter backed by `adapter.fence_event`
/// (signaled from `DxgkDdiDpcRoutine` on QEMU MSI-X completion IRQ). Eliminates the
/// 15.6 ms Windows timer-tick sleep penalty of `KeDelayExecutionThread` and avoids spinlock
/// contention via lock-free atomic fast-path checks.
unsafe fn wait_for_virtio_fence(
    adapter: &mut ViogpuAdapter,
    target_fence: u64,
    max_ms: u32,
) -> (bool, bool, u64, u32) {
    // Fast lock-free check: if DPC already retired `target_fence`, return with zero lock traffic.
    let cached_done = adapter.last_completed_virtio_fence.load(Ordering::Acquire);
    if cached_done >= target_fence {
        return (
            true,
            false,
            cached_done,
            adapter.last_completed_fence.load(Ordering::Acquire),
        );
    }

    let mut signaled = false;
    let mut removed = false;
    let mut last_done = cached_done;
    let mut latest_hw_wddm_fence = 0u32;

    // Phase 1: brief polled spin catches sub-50 us QEMU completions without touching dispatcher lock,
    // using a short PAUSE backoff between spinlock probes so sibling-CPU DPCs are never starved.
    for iter in 0..64u32 {
        let atomic_done = adapter.last_completed_virtio_fence.load(Ordering::Acquire);
        if atomic_done >= target_fence {
            return (
                true,
                false,
                atomic_done,
                adapter.last_completed_fence.load(Ordering::Acquire),
            );
        }
        if (iter & 3) == 0 {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    let _ = gpu.drain_completed_queues();
                    last_done = gpu.last_completed_fence;
                    adapter
                        .last_completed_virtio_fence
                        .store(last_done, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                    if last_done >= target_fence {
                        signaled = true;
                    }
                }
                None => {
                    removed = true;
                }
            }
        }
        if removed || signaled {
            return (signaled, removed, last_done, latest_hw_wddm_fence);
        }
        for _ in 0..16 {
            core::hint::spin_loop();
        }
    }

    // Phase 2: interrupt-driven `KeWaitForSingleObject` with 2 ms safety timeout.
    let mut qpc_freq: LARGE_INTEGER = 0;
    let start_qpc = KeQueryPerformanceCounter(&mut qpc_freq);
    let deadline_ticks = if qpc_freq > 0 {
        ((qpc_freq as u128) * (max_ms as u128) / 1000) as i64
    } else {
        (max_ms as i64) * 10_000
    };
    let wait_slice: LARGE_INTEGER = -20_000; // 2 ms safety timeout (wakes in ~50 us on DPC)

    loop {
        {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    let _ = gpu.drain_completed_queues();
                    last_done = gpu.last_completed_fence;
                    adapter
                        .last_completed_virtio_fence
                        .store(last_done, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                    if last_done >= target_fence {
                        signaled = true;
                    } else {
                        // Reset while holding `adapter.lock` so `ddi_dpc_routine` cannot race.
                        KeResetEvent(&mut adapter.fence_event);
                    }
                }
                None => {
                    removed = true;
                }
            }
        }
        if removed || signaled {
            break;
        }
        let now_qpc = KeQueryPerformanceCounter(core::ptr::null_mut());
        if now_qpc.saturating_sub(start_qpc) >= deadline_ticks {
            break;
        }
        let _ = KeWaitForSingleObject(
            (&mut adapter.fence_event as *mut KEVENT) as PVOID,
            0, // Executive
            0, // KernelMode
            0, // Alertable = FALSE
            &wait_slice,
        );
    }

    (signaled, removed, last_done, latest_hw_wddm_fence)
}

/// 256 KiB stripe size limits each `DISPATCH_LEVEL` `adapter.lock` memcpy hold during 4K RDP
/// `TransferFromHost3d`/`TransferToHost3d` to ~15-30 us instead of ~250-500 us, letting DPCs,
/// VSync ticks, cursor updates, and `dwm.exe` interleave cleanly without spinlock starvation.
const ESC_STRIPE_BYTES: usize = 256 * 1024;
const MAX_POOLED_STRIPES: usize = 4;

/// Cooperatively waits at `PASSIVE_LEVEL` (with `adapter.lock` released) whenever `controlq`
/// is at or above its backpressure threshold, preventing `VirtqueueError::RingFull` command
/// drops and eliminating multi-millisecond `DISPATCH_LEVEL` spin-stalls under multi-process
/// 4K RDP + DWM load. Returns `false` if the device was removed.
unsafe fn wait_for_controlq_space(adapter: &mut ViogpuAdapter, max_ms: u32) -> bool {
    let mut qpc_freq: LARGE_INTEGER = 0;
    let start_qpc = KeQueryPerformanceCounter(&mut qpc_freq);
    let deadline_ticks = if qpc_freq > 0 {
        ((qpc_freq as u128) * (max_ms as u128) / 1000) as i64
    } else {
        (max_ms as i64) * 10_000
    };

    loop {
        let mut latest_hw_wddm_fence = 0u32;
        let wait_target = {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    let target = gpu.controlq_backpressure_fence();
                    adapter
                        .last_completed_virtio_fence
                        .store(gpu.last_completed_fence, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                    Some(target)
                }
                None => None,
            }
        };
        maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);
        let Some(target_opt) = wait_target else {
            return false;
        };
        let Some(target_fence) = target_opt else {
            return true;
        };

        let now_qpc = KeQueryPerformanceCounter(core::ptr::null_mut());
        let elapsed = now_qpc.saturating_sub(start_qpc);
        if elapsed >= deadline_ticks {
            return true;
        }
        let rem_ticks = (deadline_ticks - elapsed).max(1);
        let rem_ms = if qpc_freq > 0 {
            (((rem_ticks as u128) * 1000) / (qpc_freq as u128)).clamp(1, 200) as u32
        } else {
            ((rem_ticks / 10_000).clamp(1, 200)) as u32
        };
        let (_, removed, _, wddm_f) = wait_for_virtio_fence(adapter, target_fence, rem_ms);
        maybe_queue_wddm_fence_dpc(adapter, wddm_f);
        if removed {
            return false;
        }
    }
}

/// Frees a list of DMA backing chunks safely at `PASSIVE_LEVEL` without holding `adapter.lock`.
unsafe fn free_dma_chunks_passive(chunks: alloc::vec::Vec<DmaAllocation>) {
    for c in chunks {
        if !c.va.is_null() {
            MmFreeContiguousMemory(c.va as PVOID);
        }
    }
}

/// Allocates scatter-gather cached DMA backing chunks (`1 MiB -> 256 KiB -> 64 KiB -> 4 KiB`)
/// at `PASSIVE_LEVEL` without holding `adapter.lock`, avoiding `DISPATCH_LEVEL` PFN stalls and
/// fragmentation failures on 33.2 MiB 4K RDP surfaces.
unsafe fn alloc_dma_backing_passive(
    highest_pa: i64,
    size: usize,
) -> Option<alloc::vec::Vec<DmaAllocation>> {
    let total_aligned = (size.max(4096) + 4095) & !4095;
    let mut chunks: alloc::vec::Vec<DmaAllocation> = alloc::vec::Vec::new();
    const CHUNK_TIERS: [usize; 4] = [1024 * 1024, 256 * 1024, 64 * 1024, 4096];
    let mut remaining = total_aligned;
    while remaining > 0 {
        let mut allocated = None;
        for &tier in &CHUNK_TIERS {
            let want = (remaining.min(tier) + 4095) & !4095;
            let va = MmAllocateContiguousMemorySpecifyCache(
                want,
                0,
                highest_pa,
                0,
                MM_CACHED,
            );
            if !va.is_null() {
                core::ptr::write_bytes(va as *mut u8, 0, want);
                let pa = MmGetPhysicalAddress(va) as u64;
                allocated = Some(DmaAllocation {
                    va: va as *mut u8,
                    pa,
                    size: want,
                });
                break;
            }
        }
        match allocated {
            Some(dma) => {
                if chunks.try_reserve(1).is_err() {
                    MmFreeContiguousMemory(dma.va as PVOID);
                    free_dma_chunks_passive(chunks);
                    return None;
                }
                remaining = remaining.saturating_sub(dma.size);
                chunks.push(dma);
            }
            None => {
                free_dma_chunks_passive(chunks);
                return None;
            }
        }
    }
    Some(chunks)
}

/// Ensures `res_id` has guest DMA backing attached, performing any large contiguous DMA
/// allocations at `PASSIVE_LEVEL` outside `adapter.lock`.
unsafe fn ensure_resource_backing_passive(
    adapter: &mut ViogpuAdapter,
    res_id: u32,
) -> Result<(), NTSTATUS> {
    let needed = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_ref() {
            Some(gpu) => gpu.resource_backing_needed(res_id),
            None => return Err(STATUS_DEVICE_REMOVED),
        }
    };
    let Some(byte_size) = needed else {
        return Ok(());
    };
    let Some(chunks) = alloc_dma_backing_passive(adapter.highest_physical_address, byte_size) else {
        return Err(STATUS_NO_MEMORY);
    };
    if !wait_for_controlq_space(adapter, 2000) {
        free_dma_chunks_passive(chunks);
        return Err(STATUS_DEVICE_REMOVED);
    }
    let mut latest_hw_wddm_fence = 0u32;
    let attach_outcome = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => {
                let res = gpu.attach_prebuilt_backing(res_id, chunks);
                adapter
                    .last_completed_virtio_fence
                    .store(gpu.last_completed_fence, Ordering::Release);
                latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                Ok(res)
            }
            None => Err(chunks),
        }
    };
    maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);
    match attach_outcome {
        Err(chunks) => {
            free_dma_chunks_passive(chunks);
            Err(STATUS_DEVICE_REMOVED)
        }
        Ok(Ok(unused_chunks)) => {
            if !unused_chunks.is_empty() {
                free_dma_chunks_passive(unused_chunks);
            }
            Ok(())
        }
        Ok(Err((_, chunks))) => {
            free_dma_chunks_passive(chunks);
            Err(STATUS_UNSUCCESSFUL)
        }
    }
}

/// RAII guard borrowing a pooled NonPagedPool transfer stripe from `ViogpuAdapter` so even
/// early `STATUS_DEVICE_REMOVED` returns always recycle the buffer cleanly with zero leaks.
struct EscapeStripeGuard {
    adapter: *mut ViogpuAdapter,
    buf: alloc::vec::Vec<u8>,
}

impl EscapeStripeGuard {
    unsafe fn acquire(adapter: &mut ViogpuAdapter, want_len: usize) -> Option<Self> {
        let cap = want_len.min(ESC_STRIPE_BYTES);
        let mut buf = {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            adapter.escape_stripe_pool.pop()
        }
        .unwrap_or_default();
        if buf.capacity() < cap {
            let grow = cap.saturating_sub(buf.len());
            if buf.try_reserve(grow).is_err() {
                return None;
            }
        }
        buf.set_len(cap);
        Some(Self {
            adapter: adapter as *mut ViogpuAdapter,
            buf,
        })
    }
}

impl Drop for EscapeStripeGuard {
    fn drop(&mut self) {
        let mut buf = core::mem::take(&mut self.buf);
        if buf.capacity() <= ESC_STRIPE_BYTES + 4096 {
            unsafe {
                let adapter = &mut *self.adapter;
                let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                if adapter.escape_stripe_pool.len() < MAX_POOLED_STRIPES {
                    buf.clear();
                    adapter.escape_stripe_pool.push(buf);
                    return;
                }
            }
        }
        drop(buf);
    }
}

#[inline]
unsafe fn maybe_queue_wddm_fence_dpc(adapter: &ViogpuAdapter, latest_hw_wddm_fence: u32) {
    if latest_hw_wddm_fence != 0 {
        let prev = adapter.last_completed_fence.load(Ordering::Acquire);
        if prev == 0 || (latest_hw_wddm_fence.wrapping_sub(prev) as i32) > 0 {
            if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
                queue_dpc(adapter.dxgk_interface.DeviceHandle);
            }
        }
    }
}

/// Records Escape-created contexts and resources on `ViogpuDeviceHandle` (while `adapter.lock`
/// is held) so `DxgkDdiDestroyDevice` can automatically reclaim them if a user process crashes.
unsafe fn track_escape_device_ownership(
    h_device: HANDLE,
    kernel_buf: &[u8],
    status: ViogpuStatus,
) {
    if h_device.is_null() || status != ViogpuStatus::Ok || kernel_buf.len() < size_of::<ViogpuEscapeHeader>() {
        return;
    }
    let hdr = core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader);
    let Ok(op) = hdr.validate() else {
        return;
    };
    let dev = &mut *(h_device as *mut ViogpuDeviceHandle);
    match op {
        ViogpuEscapeOpcode::CreateContext
            if kernel_buf.len() >= size_of::<ViogpuEscapeCreateContext>() =>
        {
            let req = core::ptr::read_unaligned(
                kernel_buf.as_ptr() as *const ViogpuEscapeCreateContext
            );
            if req.out_ctx_id != 0 && !dev.owned_escape_ctxs.contains(&req.out_ctx_id) {
                if dev.owned_escape_ctxs.try_reserve(1).is_ok() {
                    dev.owned_escape_ctxs.push(req.out_ctx_id);
                }
            }
        }
        ViogpuEscapeOpcode::DestroyContext
            if kernel_buf.len() >= size_of::<ViogpuEscapeDestroyContext>() =>
        {
            let req = core::ptr::read_unaligned(
                kernel_buf.as_ptr() as *const ViogpuEscapeDestroyContext
            );
            dev.owned_escape_ctxs.retain(|&id| id != req.ctx_id);
        }
        ViogpuEscapeOpcode::CreateResource3d
            if kernel_buf.len() >= size_of::<ViogpuEscapeCreateResource3d>() =>
        {
            let req = core::ptr::read_unaligned(
                kernel_buf.as_ptr() as *const ViogpuEscapeCreateResource3d
            );
            if req.out_res_id != 0 {
                dev.owned_escape_resources.insert(req.out_res_id);
            }
        }
        ViogpuEscapeOpcode::CreateBlob
            if kernel_buf.len() >= size_of::<ViogpuEscapeCreateBlob>() =>
        {
            let req = core::ptr::read_unaligned(
                kernel_buf.as_ptr() as *const ViogpuEscapeCreateBlob
            );
            if req.out_res_id != 0 {
                dev.owned_escape_resources.insert(req.out_res_id);
            }
        }
        ViogpuEscapeOpcode::DestroyResource
            if kernel_buf.len() >= size_of::<ViogpuEscapeResourceOp>() =>
        {
            let req = core::ptr::read_unaligned(
                kernel_buf.as_ptr() as *const ViogpuEscapeResourceOp
            );
            dev.owned_escape_resources.remove(&req.res_id);
        }
        _ => {}
    }
}

/// Zero-copy `Submit3d` fast path: acquires a pooled physically contiguous DMA buffer under lock,
/// copies the VirGL payload ONCE at `PASSIVE_LEVEL` directly into `dma.va + SUBMIT_3D_HEADER_SIZE`,
/// submits to `controlq`, and writes back ONLY the 48-byte `ViogpuEscapeSubmit3d` response header.
#[inline(never)]
unsafe fn handle_escape_submit_3d_fast(
    adapter: &mut ViogpuAdapter,
    esc: &DXGKARG_ESCAPE,
    esc_len: usize,
) -> NTSTATUS {
    let hdr_sz = size_of::<ViogpuEscapeSubmit3d>();
    let mut req = core::ptr::read_unaligned(esc.pPrivateDriverData as *const ViogpuEscapeSubmit3d);
    let cmd_len = req.cmd_size as usize;
    if cmd_len > VIOGPU_MAX_INLINE_SUBMIT_BYTES || hdr_sz.saturating_add(cmd_len) > esc_len {
        req.header.status = ViogpuStatus::InvalidParameter as i32;
        core::ptr::write_unaligned(esc.pPrivateDriverData as *mut ViogpuEscapeSubmit3d, req);
        return STATUS_INVALID_PARAMETER;
    }

    let alloc_res: Option<Result<DmaAllocation, DeviceError>> = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        adapter
            .gpu
            .as_mut()
            .map(|gpu| gpu.alloc_submit_3d_dma(cmd_len))
    };
    let dma = match alloc_res {
        None => return STATUS_DEVICE_REMOVED,
        Some(Err(_)) => {
            req.header.status = ViogpuStatus::OutOfMemory as i32;
            core::ptr::write_unaligned(esc.pPrivateDriverData as *mut ViogpuEscapeSubmit3d, req);
            return STATUS_NO_MEMORY;
        }
        Some(Ok(d)) => d,
    };

    // Copy payload straight from `esc.pPrivateDriverData` (potentially PagedPool) into cached
    // NonPaged DMA memory while at PASSIVE_LEVEL with `adapter.lock` released!
    if cmd_len > 0 {
        let src_ptr = (esc.pPrivateDriverData as *const u8).add(hdr_sz);
        core::ptr::copy_nonoverlapping(src_ptr, dma.va.add(SUBMIT_3D_HEADER_SIZE), cmd_len);
    }

    // Wait cooperatively at PASSIVE_LEVEL if `controlq` is congested before re-acquiring lock.
    if !wait_for_controlq_space(adapter, 3000) {
        if !dma.va.is_null() {
            MmFreeContiguousMemory(dma.va as PVOID);
        }
        return STATUS_DEVICE_REMOVED;
    }

    let mut latest_hw_wddm_fence = 0u32;
    let submit_res = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => {
                let r = gpu.submit_3d_prepared(req.ctx_id, dma, cmd_len, req.ring_idx, None);
                adapter
                    .last_completed_virtio_fence
                    .store(gpu.last_completed_fence, Ordering::Release);
                latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                Some(r)
            }
            None => None,
        }
    };

    let status = match submit_res {
        None => {
            // Device was concurrently stopped before we re-acquired lock: free DMA safely at PASSIVE_LEVEL.
            if !dma.va.is_null() {
                MmFreeContiguousMemory(dma.va as PVOID);
            }
            return STATUS_DEVICE_REMOVED;
        }
        Some(Ok(fence_id)) => {
            req.out_fence_id = fence_id;
            ViogpuStatus::Ok
        }
        Some(Err(DeviceError::NotSupported)) => ViogpuStatus::NotSupported,
        Some(Err(DeviceError::InvalidParameter)) => ViogpuStatus::InvalidParameter,
        Some(Err(_)) => ViogpuStatus::DeviceError,
    };

    maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);
    req.header.status = status as i32;
    core::ptr::write_unaligned(esc.pPrivateDriverData as *mut ViogpuEscapeSubmit3d, req);
    viogpu_status_to_ntstatus(status)
}

#[inline]
fn viogpu_status_to_ntstatus(status: ViogpuStatus) -> NTSTATUS {
    match status {
        ViogpuStatus::Ok => STATUS_SUCCESS,
        ViogpuStatus::BufferTooSmall => STATUS_BUFFER_TOO_SMALL,
        ViogpuStatus::NotSupported => STATUS_NOT_SUPPORTED,
        ViogpuStatus::InvalidParameter
        | ViogpuStatus::InvalidMagic
        | ViogpuStatus::UnsupportedVersion
        | ViogpuStatus::InvalidOpcode => STATUS_INVALID_PARAMETER,
        ViogpuStatus::OutOfMemory => STATUS_NO_MEMORY,
        _ => STATUS_UNSUCCESSFUL,
    }
}

unsafe extern "system" fn ddi_escape(h_adapter: HANDLE, args: *const DXGKARG_ESCAPE) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 12);
    let esc = &*args;
    let esc_len = esc.PrivateDriverDataSize as usize;
    // Allow up to 40 MiB so a full 4K BGRA8 frame (33.2 MiB) completes in a single
    // `TransferFromHost3d` / `TransferToHost3d` round-trip instead of 4 serial strips.
    if esc.pPrivateDriverData.is_null() || esc_len == 0 || esc_len > 40 * 1024 * 1024 {
        return STATUS_INVALID_PARAMETER;
    }

    // Fast paths for `Submit3d`, `TransferFromHost3d`, and `TransferToHost3d`:
    // peek the header at PASSIVE_LEVEL to bypass generic kernel buffer alloc/zero-fill/copy-back.
    if esc_len >= size_of::<ViogpuEscapeHeader>() {
        let peek_hdr =
            core::ptr::read_unaligned(esc.pPrivateDriverData as *const ViogpuEscapeHeader);
        match peek_hdr.validate() {
            Ok(ViogpuEscapeOpcode::Submit3d) if esc_len >= size_of::<ViogpuEscapeSubmit3d>() => {
                return handle_escape_submit_3d_fast(adapter, esc, esc_len);
            }
            Ok(ViogpuEscapeOpcode::TransferFromHost3d)
                if esc_len >= size_of::<ViogpuEscapeTransfer3d>() =>
            {
                let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
                let mut req = core::ptr::read_unaligned(
                    esc.pPrivateDriverData as *const ViogpuEscapeTransfer3d,
                );
                let data_len = req.data_size as usize;
                let mut latest_hw_wddm_fence = 0u32;
                let status = if hdr_sz.saturating_add(data_len) > esc_len {
                    ViogpuStatus::BufferTooSmall
                } else {
                    let backing_ok = match ensure_resource_backing_passive(adapter, req.res_id) {
                        Ok(()) => true,
                        Err(STATUS_DEVICE_REMOVED) => return STATUS_DEVICE_REMOVED,
                        Err(_) => false,
                    };
                    if !backing_ok {
                        ViogpuStatus::OutOfMemory
                    } else if !wait_for_controlq_space(adapter, 3000) {
                        return STATUS_DEVICE_REMOVED;
                    } else {
                    let submit_res = {
                        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                        match adapter.gpu.as_mut() {
                            Some(gpu) => {
                                let r = gpu.submit_transfer_from_host_3d_async(
                                    req.ctx_id,
                                    req.res_id,
                                    req.box3d,
                                    req.offset,
                                    req.level,
                                    req.stride,
                                    req.layer_stride,
                                );
                                adapter
                                    .last_completed_virtio_fence
                                    .store(gpu.last_completed_fence, Ordering::Release);
                                latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                                Some(r)
                            }
                            None => None,
                        }
                    };
                    match submit_res {
                        None => return STATUS_DEVICE_REMOVED,
                        Some(Err(_)) => ViogpuStatus::DeviceError,
                        Some(Ok(target_fence)) => {
                            let (signaled, removed, _, wddm_f) =
                                wait_for_virtio_fence(adapter, target_fence, 3000);
                            if wddm_f != 0 {
                                latest_hw_wddm_fence = wddm_f;
                            }
                            if removed {
                                return STATUS_DEVICE_REMOVED;
                            }
                            if !signaled {
                                ViogpuStatus::Timeout
                            } else if data_len > 0 {
                                match EscapeStripeGuard::acquire(adapter, data_len) {
                                    None => ViogpuStatus::OutOfMemory,
                                    Some(mut stripe_guard) => {
                                        let stripe_cap = stripe_guard.buf.len();
                                        let dst_base =
                                            (esc.pPrivateDriverData as *mut u8).add(hdr_sz);
                                        let mut off = 0usize;
                                        let mut copy_ok = true;
                                        while off < data_len {
                                            let chunk = (data_len - off).min(stripe_cap);
                                            let ok = {
                                                let _guard =
                                                    SpinLockGuard::acquire(&mut adapter.lock);
                                                match adapter.gpu.as_ref() {
                                                    Some(gpu) => gpu
                                                        .read_resource_backing(
                                                            req.res_id,
                                                            (req.offset as usize)
                                                                .saturating_add(off),
                                                            &mut stripe_guard.buf[..chunk],
                                                        )
                                                        .is_ok(),
                                                    None => return STATUS_DEVICE_REMOVED,
                                                }
                                            };
                                            if !ok {
                                                copy_ok = false;
                                                break;
                                            }
                                            core::ptr::copy_nonoverlapping(
                                                stripe_guard.buf.as_ptr(),
                                                dst_base.add(off),
                                                chunk,
                                            );
                                            off += chunk;
                                        }
                                        if copy_ok {
                                            ViogpuStatus::Ok
                                        } else {
                                            ViogpuStatus::DeviceError
                                        }
                                    }
                                }
                            } else {
                                ViogpuStatus::Ok
                            }
                        }
                    }
                    }
                };
                maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);
                req.header.status = status as i32;
                core::ptr::write_unaligned(
                    esc.pPrivateDriverData as *mut ViogpuEscapeTransfer3d,
                    req,
                );
                return viogpu_status_to_ntstatus(status);
            }
            Ok(ViogpuEscapeOpcode::TransferToHost3d)
                if esc_len >= size_of::<ViogpuEscapeTransfer3d>() =>
            {
                let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
                let mut req = core::ptr::read_unaligned(
                    esc.pPrivateDriverData as *const ViogpuEscapeTransfer3d,
                );
                let data_len = req.data_size as usize;
                let mut latest_hw_wddm_fence = 0u32;
                let status = if hdr_sz.saturating_add(data_len) > esc_len {
                    ViogpuStatus::BufferTooSmall
                } else {
                    let mut write_ok = match ensure_resource_backing_passive(adapter, req.res_id) {
                        Ok(()) => true,
                        Err(STATUS_DEVICE_REMOVED) => return STATUS_DEVICE_REMOVED,
                        Err(_) => false,
                    };
                    if write_ok && data_len > 0 {
                        // Wait cooperatively at PASSIVE_LEVEL ONLY if an earlier async
                        // `TransferToHost3d` on this exact same resource is still reading
                        // `res.backing` on the host, eliminating back-to-back DMA races
                        // (e.g. Dynamic CB/VB `Map(DISCARD)` + `Draw` + `Map(DISCARD)`).
                        let pending_fence = {
                            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                            match adapter.gpu.as_mut() {
                                Some(gpu) => {
                                    let pf = gpu.pending_transfer_to_host_fence(req.res_id);
                                    adapter
                                        .last_completed_virtio_fence
                                        .store(gpu.last_completed_fence, Ordering::Release);
                                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                                    pf
                                }
                                None => return STATUS_DEVICE_REMOVED,
                            }
                        };
                        if pending_fence != 0 {
                            let (_, removed, _, wddm_f) =
                                wait_for_virtio_fence(adapter, pending_fence, 3000);
                            if wddm_f != 0 {
                                latest_hw_wddm_fence = wddm_f;
                            }
                            if removed {
                                return STATUS_DEVICE_REMOVED;
                            }
                        }
                        let Some(mut stripe_guard) = EscapeStripeGuard::acquire(adapter, data_len)
                        else {
                            req.header.status = ViogpuStatus::OutOfMemory as i32;
                            core::ptr::write_unaligned(
                                esc.pPrivateDriverData as *mut ViogpuEscapeTransfer3d,
                                req,
                            );
                            return STATUS_NO_MEMORY;
                        };
                        let stripe_cap = stripe_guard.buf.len();
                        let src_base = (esc.pPrivateDriverData as *const u8).add(hdr_sz);
                        let mut off = 0usize;
                        while off < data_len {
                            let chunk = (data_len - off).min(stripe_cap);
                            core::ptr::copy_nonoverlapping(
                                src_base.add(off),
                                stripe_guard.buf.as_mut_ptr(),
                                chunk,
                            );
                            let ok = {
                                let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                                match adapter.gpu.as_mut() {
                                    Some(gpu) => gpu
                                        .write_resource_backing(
                                            req.res_id,
                                            (req.offset as usize).saturating_add(off),
                                            &stripe_guard.buf[..chunk],
                                        )
                                        .is_ok(),
                                    None => return STATUS_DEVICE_REMOVED,
                                }
                            };
                            if !ok {
                                write_ok = false;
                                break;
                            }
                            off += chunk;
                        }
                    }
                    if !write_ok {
                        ViogpuStatus::DeviceError
                    } else if !wait_for_controlq_space(adapter, 3000) {
                        return STATUS_DEVICE_REMOVED;
                    } else {
                        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                        match adapter.gpu.as_mut() {
                            Some(gpu) => {
                                let r = gpu.submit_transfer_to_host_3d_only(
                                    req.ctx_id,
                                    req.res_id,
                                    req.box3d,
                                    req.offset,
                                    req.level,
                                    req.stride,
                                    req.layer_stride,
                                );
                                adapter
                                    .last_completed_virtio_fence
                                    .store(gpu.last_completed_fence, Ordering::Release);
                                latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                                match r {
                                    Ok(fence_id) => {
                                        req.out_fence_id = fence_id;
                                        ViogpuStatus::Ok
                                    }
                                    Err(_) => ViogpuStatus::DeviceError,
                                }
                            }
                            None => return STATUS_DEVICE_REMOVED,
                        }
                    }
                };
                maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);
                req.header.status = status as i32;
                core::ptr::write_unaligned(
                    esc.pPrivateDriverData as *mut ViogpuEscapeTransfer3d,
                    req,
                );
                return viogpu_status_to_ntstatus(status);
            }
            _ => {}
        }
    }

    // `dxgkrnl` may back `esc.pPrivateDriverData` in PagedPool! Copy to NonPaged memory at
    // PASSIVE_LEVEL before ever acquiring `adapter.lock` (DISPATCH_LEVEL). Use a small 512-byte
    // stack buffer for control escapes (CreateResource3d, DestroyResource, WaitFence, Attach, etc.)
    // to eliminate kernel pool alloc/free completely without approaching the 4 KiB `__chkstk` limit.
    const SMALL_ESC_STACK_BYTES: usize = 512;
    let mut stack_buf = [0u8; SMALL_ESC_STACK_BYTES];
    let mut heap_buf = alloc::vec::Vec::new();
    let kernel_buf: &mut [u8] = if esc_len <= SMALL_ESC_STACK_BYTES {
        &mut stack_buf[..esc_len]
    } else {
        if heap_buf.try_reserve_exact(esc_len).is_err() {
            return STATUS_NO_MEMORY;
        }
        heap_buf.set_len(esc_len);
        &mut heap_buf[..esc_len]
    };
    core::ptr::copy_nonoverlapping(
        esc.pPrivateDriverData as *const u8,
        kernel_buf.as_mut_ptr(),
        esc_len,
    );

    // Handle `WaitFence`, `TransferFromHost3d`, and `ReportUmdDiag` cooperatively at PASSIVE_LEVEL.
    let mut latest_hw_wddm_fence = 0u32;
    let status = if esc_len >= size_of::<ViogpuEscapeUmdDiag>()
        && matches!(
            core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader).validate(),
            Ok(ViogpuEscapeOpcode::ReportUmdDiag)
        )
    {
        let req = core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeUmdDiag);
        let prev_flags = adapter
            .umd_diag_flags
            .fetch_or(req.flags_or, Ordering::AcqRel);
        let new_flags = prev_flags | req.flags_or;
        if new_flags != prev_flags {
            kdiag_u32(&DIAG_UMD_FLAGS, new_flags);
        }
        if req.last_err != 0 {
            let prev_err = adapter.umd_diag_err.swap(req.last_err, Ordering::AcqRel);
            if prev_err != req.last_err {
                kdiag_u32(&DIAG_UMD_ERR, req.last_err);
            }
        }
        if req.proc_tag != 0 {
            let prev_proc = adapter.umd_diag_proc.swap(req.proc_tag, Ordering::AcqRel);
            if prev_proc != req.proc_tag {
                kdiag_u32(&DIAG_UMD_PROC, req.proc_tag);
            }
        }
        let mut count_changed = false;
        match req.event_kind {
            1 => {
                adapter.umd_diag_devs.fetch_add(1, Ordering::AcqRel);
                count_changed = true;
            }
            2 => {
                adapter.umd_diag_opens.fetch_add(1, Ordering::AcqRel);
                count_changed = true;
            }
            3 => {
                adapter.umd_diag_draws.fetch_add(1, Ordering::AcqRel);
                count_changed = true;
            }
            4 => {
                adapter.umd_diag_presents.fetch_add(1, Ordering::AcqRel);
                count_changed = true;
            }
            _ => {}
        }
        if count_changed {
            let packed = ((adapter.umd_diag_presents.load(Ordering::Acquire).min(0xFF)) << 24)
                | ((adapter.umd_diag_draws.load(Ordering::Acquire).min(0xFF)) << 16)
                | ((adapter.umd_diag_opens.load(Ordering::Acquire).min(0xFF)) << 8)
                | (adapter.umd_diag_devs.load(Ordering::Acquire).min(0xFF));
            if adapter.last_umd_counts_packed.swap(packed, Ordering::AcqRel) != packed {
                kdiag_u32(&DIAG_UMD_COUNTS, packed);
            }
        }
        ViogpuStatus::Ok
    } else if esc_len >= size_of::<ViogpuEscapeUmdLog>()
        && matches!(
            core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader).validate(),
            Ok(ViogpuEscapeOpcode::ReportUmdLog)
        )
    {
        let req = core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeUmdLog);
        let msg_len = (req.len as usize).min(req.msg.len());
        let snapshot = if msg_len > 0 {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            const MAX_DIAG_LOG_BYTES: usize = 3600;
            if adapter.umd_diag_log.len() + msg_len + 1 <= MAX_DIAG_LOG_BYTES {
                if !adapter.umd_diag_log.is_empty() {
                    let _ = adapter.umd_diag_log.try_reserve(msg_len + 1);
                    if adapter.umd_diag_log.capacity() >= adapter.umd_diag_log.len() + msg_len + 1 {
                        adapter.umd_diag_log.push(b'\n');
                        adapter.umd_diag_log.extend_from_slice(&req.msg[..msg_len]);
                    }
                } else {
                    let _ = adapter.umd_diag_log.try_reserve(msg_len);
                    if adapter.umd_diag_log.capacity() >= msg_len {
                        adapter.umd_diag_log.extend_from_slice(&req.msg[..msg_len]);
                    }
                }
                let mut copy = alloc::vec::Vec::new();
                if copy.try_reserve_exact(adapter.umd_diag_log.len()).is_ok() {
                    copy.extend_from_slice(&adapter.umd_diag_log);
                    Some(copy)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(bytes) = snapshot {
            kdiag_str(&DIAG_LOG, &bytes);
        }
        ViogpuStatus::Ok
    } else if esc_len >= size_of::<ViogpuEscapeFence>() {
        let hdr = core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader);
        if matches!(hdr.validate(), Ok(ViogpuEscapeOpcode::WaitFence)) {
            let mut req =
                core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeFence);
            let max_ms = req.timeout_ms.clamp(1, 2000);
            let mut signaled = false;
            let mut last_done = 0u64;
            let mut removed = false;
            let mut target_fence = req.fence_id;

            // Resolve sentinel `u64::MAX` once to the latest submitted VirtIO fence so we wait
            // for all already-queued WDDM 2.0 `SubmitCommandVirtual` work without racing future frames.
            if target_fence == u64::MAX {
                let _guard = SpinLockGuard::acquire(&mut adapter.lock);
                match adapter.gpu.as_mut() {
                    Some(gpu) => {
                        let _ = gpu.drain_completed_queues();
                        target_fence = gpu.last_submitted_fence();
                        last_done = gpu.last_completed_fence;
                        adapter
                            .last_completed_virtio_fence
                            .store(last_done, Ordering::Release);
                        latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                        if last_done >= target_fence {
                            signaled = true;
                        }
                    }
                    None => {
                        removed = true;
                    }
                }
            }

            if !removed && !signaled {
                let (sig, rem, done, wddm_f) =
                    wait_for_virtio_fence(adapter, target_fence, max_ms);
                signaled = sig;
                removed = rem;
                last_done = done;
                if wddm_f != 0 {
                    latest_hw_wddm_fence = wddm_f;
                }
            }

            if removed {
                return STATUS_DEVICE_REMOVED;
            }
            req.signaled = u32::from(signaled);
            req.last_completed_fence = last_done;
            req.header.status = if signaled {
                ViogpuStatus::Ok as i32
            } else {
                ViogpuStatus::Timeout as i32
            };
            core::ptr::write_unaligned(kernel_buf.as_mut_ptr() as *mut ViogpuEscapeFence, req);
            if signaled {
                ViogpuStatus::Ok
            } else {
                ViogpuStatus::Timeout
            }
        } else {
            let needs_queue_space = !matches!(
                hdr.validate(),
                Ok(ViogpuEscapeOpcode::PollFence)
                    | Ok(ViogpuEscapeOpcode::QueryAdapterCaps)
                    | Ok(ViogpuEscapeOpcode::GetCapset)
                    | Ok(ViogpuEscapeOpcode::GetResourceInfo)
            );
            if needs_queue_space && !wait_for_controlq_space(adapter, 2000) {
                return STATUS_DEVICE_REMOVED;
            }
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    let st = gpu.handle_escape(kernel_buf);
                    track_escape_device_ownership(esc.hDevice, kernel_buf, st);
                    adapter
                        .last_completed_virtio_fence
                        .store(gpu.last_completed_fence, Ordering::Release);
                    latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                    st
                }
                None => return STATUS_DEVICE_REMOVED,
            }
        }
    } else {
        let needs_queue_space = kernel_buf.len() >= size_of::<ViogpuEscapeHeader>()
            && !matches!(
                core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader)
                    .validate(),
                Ok(ViogpuEscapeOpcode::PollFence)
                    | Ok(ViogpuEscapeOpcode::QueryAdapterCaps)
                    | Ok(ViogpuEscapeOpcode::GetCapset)
                    | Ok(ViogpuEscapeOpcode::GetResourceInfo)
            );
        if needs_queue_space && !wait_for_controlq_space(adapter, 2000) {
            return STATUS_DEVICE_REMOVED;
        }
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => {
                let st = gpu.handle_escape(kernel_buf);
                track_escape_device_ownership(esc.hDevice, kernel_buf, st);
                adapter
                    .last_completed_virtio_fence
                    .store(gpu.last_completed_fence, Ordering::Release);
                latest_hw_wddm_fence = gpu.last_completed_wddm_fence;
                st
            }
            None => return STATUS_DEVICE_REMOVED,
        }
    };

    // If this Escape drained a completed VirtIO fence that carried a linked WDDM submission fence,
    // queue a DPC immediately so `VidSch` gets notified without waiting for the next IRQ.
    maybe_queue_wddm_fence_dpc(adapter, latest_hw_wddm_fence);

    // Write final ABI status into header and copy response back to caller buffer at PASSIVE_LEVEL.
    if kernel_buf.len() >= size_of::<ViogpuEscapeHeader>() {
        let mut hdr = core::ptr::read_unaligned(kernel_buf.as_ptr() as *const ViogpuEscapeHeader);
        hdr.status = status as i32;
        core::ptr::write_unaligned(kernel_buf.as_mut_ptr() as *mut ViogpuEscapeHeader, hdr);
    }
    core::ptr::copy_nonoverlapping(
        kernel_buf.as_ptr(),
        esc.pPrivateDriverData as *mut u8,
        esc_len,
    );

    viogpu_status_to_ntstatus(status)
}

unsafe extern "system" fn ddi_query_current_fence(
    h_adapter: HANDLE,
    current_fence: *mut UINT,
) -> NTSTATUS {
    if h_adapter.is_null() || current_fence.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let notify_fence = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => {
                let drained = gpu.drain_completed_queues();
                adapter
                    .last_completed_virtio_fence
                    .store(gpu.last_completed_fence, Ordering::Release);
                if drained > 0 {
                    KeSetEvent(&mut adapter.fence_event, 0, 0);
                }
                let submitted = adapter.last_submitted_fence.load(Ordering::Acquire);
                let mut target = gpu.last_completed_wddm_fence;
                if !gpu.has_in_flight_wddm_fence()
                    && !adapter.pending_preempt_dirty.load(Ordering::Acquire)
                    && submitted != 0
                {
                    target = fence_max(target, submitted);
                }
                if submitted == 0 {
                    0
                } else if fence_is_newer(target, submitted) {
                    submitted
                } else {
                    target
                }
            }
            None => 0,
        }
    };
    // WDK contract: if hardware completed a newer fence not yet reported via interrupt,
    // notify `DxgkCbNotifyInterrupt` at DIRQL before returning from `DxgkDdiQueryCurrentFence`.
    if notify_fence != 0 && try_advance_completed_fence(adapter, notify_fence) {
        notify_dma_completed_at_dirql(adapter, notify_fence, 0, 0);
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }
    *current_fence = adapter.last_completed_fence.load(Ordering::Acquire);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_vidpn_source_address(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETVIDPNSOURCEADDRESS,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(h_adapter as *const ViogpuAdapter);
    mark_ddi_bit_atomic(adapter, 1 << 16);
    let sa = &*args;
    adapter
        .last_primary_address
        .store(sa.PrimaryAddress as u64, Ordering::Release);
    if adapter.vsync_enabled.load(Ordering::Acquire) {
        adapter.pending_vsync_dirty.store(true, Ordering::Release);
    }
    if sa.hAllocation.is_null() {
        if adapter.vsync_enabled.load(Ordering::Acquire) {
            if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
                queue_dpc(adapter.dxgk_interface.DeviceHandle);
            }
        }
        return STATUS_SUCCESS;
    }
    // DxgkDdiSetVidPnSourceAddress may be called at DIRQL (_IRQL_requires_max_(PROFILE_LEVEL - 1)).
    // Never acquire DISPATCH_LEVEL spinlocks, allocate memory, or stall here; record the target
    // scanout atomically and defer the VirtIO-GPU scanout update to DxgkDdiDpcRoutine.
    let alloc = &*(sa.hAllocation as *const ViogpuAllocationHandle);
    adapter
        .pending_scanout_id
        .store(sa.VidPnSourceId, Ordering::Relaxed);
    adapter
        .pending_scanout_res_id
        .store(alloc.host_res_id, Ordering::Relaxed);
    adapter
        .pending_scanout_width
        .store(alloc.width, Ordering::Relaxed);
    adapter
        .pending_scanout_height
        .store(alloc.height, Ordering::Relaxed);
    adapter.pending_scanout_dirty.store(true, Ordering::Release);

    if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
        queue_dpc(adapter.dxgk_interface.DeviceHandle);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_vidpn_source_visibility(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETVIDPNSOURCEVISIBILITY,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(h_adapter as *const ViogpuAdapter);
    let vis = &*args;
    if vis.Visible == 0 {
        adapter
            .pending_scanout_id
            .store(vis.VidPnSourceId, Ordering::Relaxed);
        adapter.pending_scanout_res_id.store(0, Ordering::Relaxed);
        adapter.pending_scanout_width.store(0, Ordering::Relaxed);
        adapter.pending_scanout_height.store(0, Ordering::Relaxed);
        adapter.pending_scanout_dirty.store(true, Ordering::Release);
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_is_supported_vidpn(_h_adapter: HANDLE, args: PVOID) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let req = &mut *(args as *mut DXGKARG_ISSUPPORTEDVIDPN);
    req.IsVidPnSupported = 1;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_recommend_functional_vidpn(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    // Instruct DMM to build a default topology and query us via DxgkDdiEnumVidPnCofuncModality.
    STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN
}

unsafe extern "system" fn ddi_enum_vidpn_cofunc_modality(
    h_adapter: HANDLE,
    args: PCVOID,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(h_adapter as *const ViogpuAdapter);
    record_ddi_bit(adapter, 1 << 13);
    kdiag_u32(&DIAG_LAST_DDI, 0x0001_0001);
    let enum_args = &*(args as *const DXGKARG_ENUMVIDPNCOFUNCMODALITY);
    let query_vidpn = match adapter.dxgk_interface.DxgkCbQueryVidPnInterface {
        Some(f) => f,
        None => {
            kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
            return STATUS_SUCCESS;
        }
    };

    let mut vidpn_iface_ptr: *const DXGK_VIDPN_INTERFACE = core::ptr::null();
    let status = query_vidpn(
        enum_args.hConstrainingVidPn,
        DXGK_VIDPN_INTERFACE_VERSION_V1,
        &mut vidpn_iface_ptr,
    );
    if status != STATUS_SUCCESS || vidpn_iface_ptr.is_null() {
        kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
        return status;
    }
    let vidpn_iface = &*vidpn_iface_ptr;

    let get_topo = match vidpn_iface.pfnGetTopology {
        Some(f) => f,
        None => {
            kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
            return STATUS_SUCCESS;
        }
    };
    let mut h_topo: HANDLE = core::ptr::null_mut();
    let mut topo_iface_ptr: *const DXGK_VIDPNTOPOLOGY_INTERFACE = core::ptr::null();
    let status = get_topo(
        enum_args.hConstrainingVidPn,
        &mut h_topo,
        &mut topo_iface_ptr,
    );
    if status != STATUS_SUCCESS || topo_iface_ptr.is_null() {
        kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
        return status;
    }
    let topo_iface = &*topo_iface_ptr;

    let (pref_w, pref_h) = adapter
        .gpu
        .as_ref()
        .map_or((1280u32, 720u32), |g| g.active_scanout_resolution());
    let candidate_modes: [(u32, u32); 5] = [
        (pref_w.max(640), pref_h.max(480)),
        (1920, 1080),
        (1280, 800),
        (1280, 720),
        (1024, 768),
    ];

    let first_fn = match topo_iface.pfnAcquireFirstPathInfo {
        Some(f) => f,
        None => {
            kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
            return STATUS_SUCCESS;
        }
    };
    let next_fn = topo_iface.pfnAcquireNextPathInfo;
    let release_path_fn = topo_iface.pfnReleasePathInfo;

    // Respect WDK `D3DKMDT_ENUMCOFUNCMODALITY_PIVOT_TYPE` rules:
    //   1 = D3DKMDT_EPT_VIDPNSOURCE (do not modify EnumPivot.VidPnSourceId's source mode set)
    //   2 = D3DKMDT_EPT_VIDPNTARGET (do not modify EnumPivot.VidPnTargetId's target mode set)
    let pivot_type = enum_args.EnumPivotType;
    let pivot_src = enum_args.EnumPivot[0];
    let pivot_tgt = enum_args.EnumPivot[1];

    let mut path_ptr: *const D3DKMDT_VIDPN_PRESENT_PATH = core::ptr::null();
    let mut st = first_fn(h_topo, &mut path_ptr);
    let mut guard = 0u32;
    while st == STATUS_SUCCESS && !path_ptr.is_null() && guard < 64 {
        guard += 1;
        let src_id = (*path_ptr).VidPnSourceId;
        let tgt_id = (*path_ptr).VidPnTargetId;

        if !(pivot_type == 1 && pivot_src == src_id) {
            populate_source_mode_set(
                vidpn_iface,
                enum_args.hConstrainingVidPn,
                src_id,
                &candidate_modes,
            );
        }
        if !(pivot_type == 2 && pivot_tgt == tgt_id) {
            populate_target_mode_set(
                vidpn_iface,
                enum_args.hConstrainingVidPn,
                tgt_id,
                &candidate_modes,
            );
        }

        let mut next_path: *const D3DKMDT_VIDPN_PRESENT_PATH = core::ptr::null();
        let next_st = match next_fn {
            Some(f) => f(h_topo, path_ptr, &mut next_path),
            None => STATUS_GRAPHICS_NO_MORE_ELEMENTS_IN_DATASET,
        };
        if let Some(rel) = release_path_fn {
            let _ = rel(h_topo, path_ptr);
        }
        if next_st != STATUS_SUCCESS || next_path.is_null() {
            break;
        }
        path_ptr = next_path;
        st = next_st;
    }

    kdiag_u32(&DIAG_LAST_DDI, 0x0002_0001);
    STATUS_SUCCESS
}

unsafe fn populate_source_mode_set(
    vidpn_iface: &DXGK_VIDPN_INTERFACE,
    h_vidpn: HANDLE,
    src_id: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    modes: &[(u32, u32)],
) {
    let (Some(acq), Some(rel), Some(create_set), Some(assign_set)) = (
        vidpn_iface.pfnAcquireSourceModeSet,
        vidpn_iface.pfnReleaseSourceModeSet,
        vidpn_iface.pfnCreateNewSourceModeSet,
        vidpn_iface.pfnAssignSourceModeSet,
    ) else {
        return;
    };

    let mut cur_set: HANDLE = core::ptr::null_mut();
    let mut cur_iface: *const DXGK_VIDPNSOURCEMODESET_INTERFACE = core::ptr::null();
    if acq(h_vidpn, src_id, &mut cur_set, &mut cur_iface) == STATUS_SUCCESS && !cur_iface.is_null() {
        let mut pinned: *const D3DKMDT_VIDPN_SOURCE_MODE = core::ptr::null();
        let has_pinned = if let Some(acq_pin) = (*cur_iface).pfnAcquirePinnedModeInfo {
            let st = acq_pin(cur_set, &mut pinned);
            if st == STATUS_SUCCESS && !pinned.is_null() {
                if let Some(rel_m) = (*cur_iface).pfnReleaseModeInfo {
                    let _ = rel_m(cur_set, pinned);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        let _ = rel(h_vidpn, cur_set);
        if has_pinned {
            return;
        }
    }

    let mut new_set: HANDLE = core::ptr::null_mut();
    let mut new_iface_ptr: *const DXGK_VIDPNSOURCEMODESET_INTERFACE = core::ptr::null();
    if create_set(h_vidpn, src_id, &mut new_set, &mut new_iface_ptr) != STATUS_SUCCESS
        || new_iface_ptr.is_null()
    {
        return;
    }
    let new_iface = &*new_iface_ptr;
    let (Some(create_mode), Some(add_mode)) = (new_iface.pfnCreateNewModeInfo, new_iface.pfnAddMode)
    else {
        let _ = rel(h_vidpn, new_set);
        return;
    };

    let mut added = 0u32;
    for &(w, h) in modes {
        let mut mode_ptr: *mut D3DKMDT_VIDPN_SOURCE_MODE = core::ptr::null_mut();
        if create_mode(new_set, &mut mode_ptr) == STATUS_SUCCESS && !mode_ptr.is_null() {
            let m = &mut *mode_ptr;
            m.Type = D3DKMDT_RMT_GRAPHICS;
            m.Format.PrimSurfSize = D3DKMDT_2DREGION { cx: w, cy: h };
            m.Format.VisibleRegionSize = D3DKMDT_2DREGION { cx: w, cy: h };
            m.Format.Stride = w.saturating_mul(4);
            m.Format.PixelFormat = D3DDDIFMT_A8R8G8B8;
            m.Format.ColorBasis = 2; // D3DKMDT_CB_SRGB
            m.Format.PixelValueAccessMode = 1; // D3DKMDT_PVAM_DIRECT
            if add_mode(new_set, mode_ptr) == STATUS_SUCCESS {
                added += 1;
            } else if let Some(rel_m) = new_iface.pfnReleaseModeInfo {
                let _ = rel_m(new_set, mode_ptr);
            }
        }
    }

    if added > 0 {
        let _ = assign_set(h_vidpn, src_id, new_set);
    } else {
        let _ = rel(h_vidpn, new_set);
    }
}

unsafe fn populate_target_mode_set(
    vidpn_iface: &DXGK_VIDPN_INTERFACE,
    h_vidpn: HANDLE,
    tgt_id: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    modes: &[(u32, u32)],
) {
    let (Some(acq), Some(rel), Some(create_set), Some(assign_set)) = (
        vidpn_iface.pfnAcquireTargetModeSet,
        vidpn_iface.pfnReleaseTargetModeSet,
        vidpn_iface.pfnCreateNewTargetModeSet,
        vidpn_iface.pfnAssignTargetModeSet,
    ) else {
        return;
    };

    let mut cur_set: HANDLE = core::ptr::null_mut();
    let mut cur_iface: *const DXGK_VIDPNTARGETMODESET_INTERFACE = core::ptr::null();
    if acq(h_vidpn, tgt_id, &mut cur_set, &mut cur_iface) == STATUS_SUCCESS && !cur_iface.is_null() {
        let mut pinned: *const D3DKMDT_VIDPN_TARGET_MODE = core::ptr::null();
        let has_pinned = if let Some(acq_pin) = (*cur_iface).pfnAcquirePinnedModeInfo {
            let st = acq_pin(cur_set, &mut pinned);
            if st == STATUS_SUCCESS && !pinned.is_null() {
                if let Some(rel_m) = (*cur_iface).pfnReleaseModeInfo {
                    let _ = rel_m(cur_set, pinned);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        let _ = rel(h_vidpn, cur_set);
        if has_pinned {
            return;
        }
    }

    let mut new_set: HANDLE = core::ptr::null_mut();
    let mut new_iface_ptr: *const DXGK_VIDPNTARGETMODESET_INTERFACE = core::ptr::null();
    if create_set(h_vidpn, tgt_id, &mut new_set, &mut new_iface_ptr) != STATUS_SUCCESS
        || new_iface_ptr.is_null()
    {
        return;
    }
    let new_iface = &*new_iface_ptr;
    let (Some(create_mode), Some(add_mode)) = (new_iface.pfnCreateNewModeInfo, new_iface.pfnAddMode)
    else {
        let _ = rel(h_vidpn, new_set);
        return;
    };

    let mut added = 0u32;
    for (idx, &(w, h)) in modes.iter().enumerate() {
        let mut mode_ptr: *mut D3DKMDT_VIDPN_TARGET_MODE = core::ptr::null_mut();
        if create_mode(new_set, &mut mode_ptr) == STATUS_SUCCESS && !mode_ptr.is_null() {
            let m = &mut *mode_ptr;
            m.VideoSignalInfo.VideoStandard = D3DKMDT_VSS_OTHER;
            m.VideoSignalInfo.TotalSize = D3DKMDT_2DREGION { cx: w, cy: h };
            m.VideoSignalInfo.ActiveSize = D3DKMDT_2DREGION { cx: w, cy: h };
            m.VideoSignalInfo.VSyncFreq = D3DDDI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            };
            m.VideoSignalInfo.HSyncFreq = D3DDDI_RATIONAL {
                Numerator: h.saturating_mul(60),
                Denominator: 1,
            };
            m.VideoSignalInfo.PixelRate = (w as usize) * (h as usize) * 60;
            m.VideoSignalInfo.AdditionalSignalInfo = 1; // Progressive scanline ordering
            m.Preference = if idx == 0 { D3DKMDT_MP_PREFERRED } else { 2 };
            if add_mode(new_set, mode_ptr) == STATUS_SUCCESS {
                added += 1;
            } else if let Some(rel_m) = new_iface.pfnReleaseModeInfo {
                let _ = rel_m(new_set, mode_ptr);
            }
        }
    }

    if added > 0 {
        let _ = assign_set(h_vidpn, tgt_id, new_set);
    } else {
        let _ = rel(h_vidpn, new_set);
    }
}

unsafe extern "system" fn ddi_commit_vidpn(h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    if !h_adapter.is_null() {
        record_ddi_bit(&*(h_adapter as *const ViogpuAdapter), 1 << 10);
        kdiag_u32(&DIAG_LAST_DDI, 0x0002_0002);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_update_active_vidpn_present_path(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_recommend_monitor_modes(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_GRAPHICS_NO_RECOMMENDED_VIDPN_TOPOLOGY
}

unsafe extern "system" fn ddi_query_vidpn_hw_capability(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_get_scanline(h_adapter: HANDLE, args: PVOID) -> NTSTATUS {
    if !args.is_null() {
        let sl = &mut *(args as *mut DXGKARG_GETSCANLINE);
        let mut freq: LARGE_INTEGER = 0;
        let now = KeQueryPerformanceCounter(&mut freq) as u64;
        let f = (freq.max(1)) as u64;
        // Simulate a 60 Hz raster scanline phase (95% active scan, 5% VBlank) so callers
        // waiting on either InVerticalBlank transitions or advancing scanlines never spin.
        let frame_ticks = (f / 60).max(1);
        let pos = now % frame_ticks;
        let active_ticks = (frame_ticks * 19) / 20;
        let height = if !h_adapter.is_null() {
            let adapter = &*(h_adapter as *const ViogpuAdapter);
            adapter.pending_scanout_height.load(Ordering::Relaxed).max(768)
        } else {
            768
        };
        if pos >= active_ticks {
            sl.InVerticalBlank = 1;
            sl.ScanLine = 0;
        } else {
            sl.InVerticalBlank = 0;
            sl.ScanLine = ((pos * (height as u64)) / active_ticks.max(1)) as UINT;
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_control_interrupt(
    h_adapter: HANDLE,
    interrupt_type: u32,
    enable: BOOLEAN,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        let adapter = &*(h_adapter as *const ViogpuAdapter);
        // Must be IRQL-safe (no registry writes): Windows can call DxgkDdiControlInterrupt at raised IRQL.
        mark_ddi_bit_atomic(adapter, 1 << 15);
        if interrupt_type == interrupt_type::CRTC_VSYNC || interrupt_type == 5 || interrupt_type == 7
        {
            adapter.vsync_enabled.store(enable != 0, Ordering::Release);
            if enable != 0 {
                adapter.pending_vsync_dirty.store(true, Ordering::Release);
                if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
                    queue_dpc(adapter.dxgk_interface.DeviceHandle);
                }
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_palette(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_set_pointer_position(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETPOINTERPOSITION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let pos = &*args;
    let visible = (pos.Flags & 0x1) != 0;
    adapter.cursor_visible = visible;
    let res_id = if visible { adapter.cursor_res_id } else { 0 };
    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    if let Some(gpu) = adapter.gpu.as_mut() {
        let _ = gpu.move_or_update_cursor(
            false,
            pos.VidPnSourceId,
            res_id,
            pos.X.max(0) as u32,
            pos.Y.max(0) as u32,
            0,
            0,
        );
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_pointer_shape(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETPOINTERSHAPE,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    record_last_ddi_once(adapter, 1 << 4, 0x0001_0005);
    let shape = &*args;
    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    if let Some(gpu) = adapter.gpu.as_mut() {
        if adapter.cursor_res_id == 0 {
            if let Ok(id) = gpu.create_resource_2d(1, shape.Width.max(64), shape.Height.max(64)) {
                adapter.cursor_res_id = id;
            }
        }
        let _ = gpu.move_or_update_cursor(
            true,
            shape.VidPnSourceId,
            adapter.cursor_res_id,
            0,
            0,
            shape.XHot,
            shape.YHot,
        );
    }
    drop(_guard);
    record_last_ddi_once(adapter, 1 << 5, 0x0002_0005);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_from_timeout(_h_adapter: HANDLE) -> NTSTATUS {
    klog_err(b"[viogpu3d] TDR: DxgkDdiResetFromTimeout invoked\n\0");
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_restart_from_timeout(_h_adapter: HANDLE) -> NTSTATUS {
    klog_info(b"[viogpu3d] TDR: DxgkDdiRestartFromTimeout completed\n\0");
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_collect_dbg_info(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_dependent_engine_group(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_engine_status(_h_adapter: HANDLE, _args: PVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_engine(h_adapter: HANDLE, args: PVOID) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let re = &mut *(args as *mut DXGKARG_RESETENGINE);
    // WDDM contract: `LastAbortedFenceId` MUST be set to the latest submitted fence (never 0),
    // otherwise `VidSch` triggers BugCheck 0x119 (0xA = DRIVER_REPORTED_INVALID_ABORTED_FENCE).
    let last_sub = adapter.last_submitted_fence.load(Ordering::Acquire);
    re.LastAbortedFenceId = last_sub;
    {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if let Some(gpu) = adapter.gpu.as_mut() {
            let _ = gpu.drain_completed_queues();
            gpu.clear_in_flight_wddm_fences();
            adapter
                .last_completed_virtio_fence
                .store(gpu.last_completed_fence, Ordering::Release);
            if last_sub != 0 {
                gpu.last_completed_wddm_fence = last_sub;
            }
        }
    }
    if last_sub != 0 {
        let _ = try_advance_completed_fence(adapter, last_sub);
    }
    adapter.pending_fence_dirty.store(false, Ordering::Release);
    adapter.pending_fence_id.store(0, Ordering::Release);
    adapter.pending_preempt_dirty.store(false, Ordering::Release);
    KeSetEvent(&mut adapter.fence_event, 0, 0);
    STATUS_SUCCESS
}
