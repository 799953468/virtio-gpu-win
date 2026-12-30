#![cfg_attr(not(any(feature = "std", test)), no_std)]

//! Shared binary ABI between `viogpu3d.sys` (WDDM Kernel-Mode Driver),
//! `viogpu3d_umd.dll` (WDDM D3D11 / Vulkan User-Mode Driver), and `viogpu-ctl.exe`.

use core::mem::size_of;
use virtio_gpu_proto::gpu::{VirtioGpuBox, VirtioGpuRect};

/// Magic tag identifying `virtio-gpu-win` Escape & DMA structures (`"VGPU"`).
pub const VIOGPU_ABI_MAGIC: u32 = 0x5550_4756;

/// Current binary ABI version.
pub const VIOGPU_ABI_VERSION: u32 = 1;

/// Maximum inline VirGL/Venus payload allowed in a single Escape `SUBMIT_3D` call (256 KiB).
pub const VIOGPU_MAX_INLINE_SUBMIT_BYTES: usize = 256 * 1024;

/// Escape command opcodes exchanged through `DxgkDdiEscape` / `D3DKMTEscape`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViogpuEscapeOpcode {
    QueryAdapterCaps = 1,
    GetCapset = 2,
    CreateContext = 3,
    DestroyContext = 4,
    CreateResource3d = 5,
    CreateBlob = 6,
    DestroyResource = 7,
    AttachResource = 8,
    DetachResource = 9,
    TransferToHost3d = 10,
    TransferFromHost3d = 11,
    Submit3d = 12,
    WaitFence = 13,
    PollFence = 14,
    MapBlob = 15,
    UnmapBlob = 16,
    PresentBlit = 17,
    FlushScanout = 18,
    GetResourceInfo = 19,
    ReportUmdDiag = 20,
    ReportUmdLog = 21,
}

impl ViogpuEscapeOpcode {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            1 => Some(Self::QueryAdapterCaps),
            2 => Some(Self::GetCapset),
            3 => Some(Self::CreateContext),
            4 => Some(Self::DestroyContext),
            5 => Some(Self::CreateResource3d),
            6 => Some(Self::CreateBlob),
            7 => Some(Self::DestroyResource),
            8 => Some(Self::AttachResource),
            9 => Some(Self::DetachResource),
            10 => Some(Self::TransferToHost3d),
            11 => Some(Self::TransferFromHost3d),
            12 => Some(Self::Submit3d),
            13 => Some(Self::WaitFence),
            14 => Some(Self::PollFence),
            15 => Some(Self::MapBlob),
            16 => Some(Self::UnmapBlob),
            17 => Some(Self::PresentBlit),
            18 => Some(Self::FlushScanout),
            19 => Some(Self::GetResourceInfo),
            20 => Some(Self::ReportUmdDiag),
            21 => Some(Self::ReportUmdLog),
            _ => None,
        }
    }
}

/// Status codes returned inside `ViogpuEscapeHeader.status`.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViogpuStatus {
    Ok = 0,
    InvalidMagic = -1,
    UnsupportedVersion = -2,
    InvalidOpcode = -3,
    InvalidParameter = -4,
    BufferTooSmall = -5,
    OutOfMemory = -6,
    DeviceError = -7,
    NotSupported = -8,
    Timeout = -9,
    NotFound = -10,
}

/// Common header prefixed to every `DxgkDdiEscape` payload buffer (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeHeader {
    pub magic: u32,
    pub version: u32,
    pub opcode: u32,
    pub flags: u32,
    pub status: i32,
    pub payload_size: u32,
}

impl ViogpuEscapeHeader {
    pub const fn new(opcode: ViogpuEscapeOpcode, payload_size: u32) -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            version: VIOGPU_ABI_VERSION,
            opcode: opcode as u32,
            flags: 0,
            status: ViogpuStatus::Ok as i32,
            payload_size,
        }
    }

    pub fn validate(&self) -> Result<ViogpuEscapeOpcode, ViogpuStatus> {
        if self.magic != VIOGPU_ABI_MAGIC {
            return Err(ViogpuStatus::InvalidMagic);
        }
        if self.version != VIOGPU_ABI_VERSION {
            return Err(ViogpuStatus::UnsupportedVersion);
        }
        match ViogpuEscapeOpcode::from_u32(self.opcode) {
            Some(op) => Ok(op),
            None => Err(ViogpuStatus::InvalidOpcode),
        }
    }
}

/// Capability flags returned by `QueryAdapterCaps`.
pub mod adapter_cap_flags {
    pub const VIRGL_3D: u32 = 1 << 0;
    pub const EDID: u32 = 1 << 1;
    pub const RESOURCE_UUID: u32 = 1 << 2;
    pub const RESOURCE_BLOB: u32 = 1 << 3;
    pub const CONTEXT_INIT: u32 = 1 << 4;
    pub const VENUS_VULKAN: u32 = 1 << 5;
    pub const HOST_VISIBLE_SHM: u32 = 1 << 6;
}

/// `QueryAdapterCaps` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViogpuEscapeAdapterCaps {
    pub header: ViogpuEscapeHeader,
    pub negotiated_features: u64,
    pub cap_flags: u32,
    pub num_scanouts: u32,
    pub num_capsets: u32,
    pub blob_alignment: u32,
    pub shm_bar_size: u64,
    pub active_scanout_width: u32,
    pub active_scanout_height: u32,
    pub last_completed_fence: u64,
    pub driver_version_major: u16,
    pub driver_version_minor: u16,
    pub driver_version_patch: u16,
    pub reserved: u16,
}

/// `GetCapset` escape payload (followed by `capset_size` bytes in the same buffer).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeGetCapset {
    pub header: ViogpuEscapeHeader,
    pub capset_index: u32,
    pub capset_id: u32,
    pub capset_version: u32,
    pub capset_size: u32,
}

/// `CreateContext` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeCreateContext {
    pub header: ViogpuEscapeHeader,
    pub capset_id: u32,
    pub out_ctx_id: u32,
    pub name_len: u32,
    pub flags: u32,
    pub debug_name: [u8; 64],
}

/// `DestroyContext` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeDestroyContext {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub reserved: u32,
}

/// `CreateResource3d` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeCreateResource3d {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
    pub out_res_id: u32,
}

/// `CreateBlob` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeCreateBlob {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub blob_mem: u32,
    pub blob_flags: u32,
    pub out_res_id: u32,
    pub blob_id: u64,
    pub size: u64,
}

/// `DestroyResource`, `AttachResource`, `DetachResource` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeResourceOp {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub res_id: u32,
}

/// `TransferToHost3d` / `TransferFromHost3d` escape payload (inline data may follow header).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeTransfer3d {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub res_id: u32,
    pub box3d: VirtioGpuBox,
    pub offset: u64,
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
    pub data_size: u32,
    pub out_fence_id: u64,
}

/// `Submit3d` escape payload (followed immediately by `cmd_size` bytes of VirGL/Venus stream).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeSubmit3d {
    pub header: ViogpuEscapeHeader,
    pub ctx_id: u32,
    pub cmd_size: u32,
    pub ring_idx: u8,
    pub request_fence: u8,
    pub reserved: [u8; 2],
    pub pad: u32,
    pub out_fence_id: u64,
}

/// `WaitFence` / `PollFence` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeFence {
    pub header: ViogpuEscapeHeader,
    pub fence_id: u64,
    pub timeout_ms: u32,
    pub signaled: u32,
    pub last_completed_fence: u64,
}

/// `MapBlob` / `UnmapBlob` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeMapBlob {
    pub header: ViogpuEscapeHeader,
    pub res_id: u32,
    pub cache_type: u32,
    pub shm_offset: u64,
    pub mapped_size: u64,
}

/// `FlushScanout` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeFlushScanout {
    pub header: ViogpuEscapeHeader,
    pub scanout_id: u32,
    pub res_id: u32,
    pub rect: VirtioGpuRect,
}

/// `GetResourceInfo` escape payload.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeResourceInfo {
    pub header: ViogpuEscapeHeader,
    pub res_id: u32,
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub is_blob: u32,
    pub byte_size: u64,
}

/// Bitflags reported by `viogpu3d_umd.dll` to `viogpu3d.sys` via `ReportUmdDiag`
/// and persisted in `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d\DiagUmdFlags`.
pub mod umd_diag_flags {
    pub const OPEN_ADAPTER_OK: u32 = 1 << 0;
    pub const CREATE_DEV_OK: u32 = 1 << 1;
    pub const CREATE_DEV_OFFLINE_CTX0: u32 = 1 << 2;
    pub const PROC_DWM: u32 = 1 << 3;
    pub const PROC_WUDF: u32 = 1 << 4;
    pub const PROC_LOGONUI: u32 = 1 << 5;
    pub const SHADER_OK: u32 = 1 << 6;
    pub const SHADER_FAIL: u32 = 1 << 7;
    pub const DRAW_CALLED: u32 = 1 << 8;
    pub const CLEAR_CALLED: u32 = 1 << 9;
    pub const PRESENT_CALLED: u32 = 1 << 10;
    pub const PRESENT_CB_OK: u32 = 1 << 11;
    pub const PRESENT_CB_FAIL: u32 = 1 << 12;
    pub const LOCK2_OK: u32 = 1 << 13;
    pub const LOCK2_FAIL: u32 = 1 << 14;
    pub const OPEN_RES_PRIV_OK: u32 = 1 << 15;
    pub const OPEN_RES_FALLBACK: u32 = 1 << 16;
    pub const MAP_READ_CALLED: u32 = 1 << 17;
    pub const MAP_READ_NONZERO: u32 = 1 << 18;
    pub const MAP_READ_ALLZERO: u32 = 1 << 19;
    pub const LOCK2_SYNC_NONZERO: u32 = 1 << 20;
    pub const LOCK2_SYNC_ALLZERO: u32 = 1 << 21;
    pub const COPY_CALLED: u32 = 1 << 22;
    pub const TRANSFER_FROM_HOST_FAIL: u32 = 1 << 23;
    pub const LOCK1_FALLBACK_OK: u32 = 1 << 24;
    pub const ALLOC_CB_FAIL: u32 = 1 << 25;
    pub const CREATE_RES3D_FAIL: u32 = 1 << 26;
    pub const SUBMIT_3D_FAIL: u32 = 1 << 27;
    pub const ROTATE_CALLED: u32 = 1 << 28;
    pub const COPY_REGION_CALLED: u32 = 1 << 29;
}

/// `ReportUmdDiag` escape payload (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeUmdDiag {
    pub header: ViogpuEscapeHeader,
    pub flags_or: u32,
    pub last_err: u32,
    pub proc_tag: u32,
    pub event_kind: u32,
}

/// `ReportUmdLog` escape payload (252 bytes) appending one ASCII diagnostic line to KMD `DiagLog`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuEscapeUmdLog {
    pub header: ViogpuEscapeHeader,
    pub len: u32,
    pub msg: [u8; 224],
}

/// Flags passed in `ViogpuAllocationPrivateData.flags`.
pub mod alloc_flags {
    /// Request placement in Dedicated Local VRAM (Segment 2) rather than Aperture (Segment 1)
    /// so Windows `dxgmms2` accounts the surface under Task Manager's Dedicated GPU Memory.
    /// Placed in bit 16 so it never collides with low-bit VirtIO-GPU 3D resource flags.
    pub const DEDICATED_VRAM: u32 = 1 << 16;

    /// Marks a `DXGI_FORMAT_A8_UNORM` texture whose host VirGL 3D resource is backed by
    /// `PIPE_FORMAT_R8G8B8A8_UNORM` (`GL_RGBA8`) so alpha-only RTV rendering, blending, color
    /// write masks, and clears work natively on OpenGL Core Profile hosts where `PIPE_FORMAT_A8_UNORM`
    /// degrades to alpha-less `GL_R8`. Cross-process `OpenResource` restores logical `A8_UNORM`
    /// metadata and `[ZERO, ZERO, ZERO, W]` SRV swizzling when this bit is set.
    pub const EMULATED_A8_AS_RGBA8: u32 = 1 << 17;
}

/// Flags passed in `ViogpuSubmitPrivateData.flags`.
pub mod submit_flags {
    /// Indicates that `cmd_bytes` of raw VirGL 3D command stream immediately follow
    /// `ViogpuSubmitPrivateData` inside `D3DDDICB_SUBMITCOMMAND::pPrivateDriverData`,
    /// letting `DxgkDdiSubmitCommandVirtual` submit directly to QEMU under `VidSch` accounting.
    pub const INLINE_VIRGL_STREAM: u32 = 1 << 0;
}

/// Maximum inline VirGL 3D byte payload carried inside `D3DDDICB_SUBMITCOMMAND::pPrivateDriverData`
/// (fits inside `DXGK_CONTEXTINFO::DmaBufferPrivateDataSize = 4096`).
pub const VIOGPU_MAX_INLINE_SUBMIT_PRIV_BYTES: usize = 3840;

/// Private driver data passed from UMD (`pfnSubmitCommandCb`) to KMD (`DxgkDdiSubmitCommandVirtual`)
/// so WDDM 2.0 `VidSch` tracks real VirtIO-GPU 3D execution duration and reports live GPU 3D
/// engine utilization in Task Manager.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViogpuSubmitPrivateData {
    pub magic: u32,
    pub cmd_bytes: u32,
    pub virtio_fence_id: u64,
    pub ctx_id: u32,
    pub flags: u32,
}

impl ViogpuSubmitPrivateData {
    pub const fn new(ctx_id: u32, cmd_bytes: u32, virtio_fence_id: u64) -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            cmd_bytes,
            virtio_fence_id,
            ctx_id,
            flags: 0,
        }
    }

    pub const fn new_inline(ctx_id: u32, cmd_bytes: u32) -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            cmd_bytes,
            virtio_fence_id: 0,
            ctx_id,
            flags: submit_flags::INLINE_VIRGL_STREAM,
        }
    }
}

/// Private driver data passed from UMD to KMD inside `DxgkDdiCreateAllocation`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuAllocationPrivateData {
    pub magic: u32,
    pub version: u32,
    pub flags: u32,
    pub target: u32,
    pub pipe_format: u32,
    pub bind_flags: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub mip_levels: u32,
    pub sample_count: u32,
    pub pitch: u32,
    pub is_primary: u32,
    pub is_3d: u32,
    pub is_blob: u32,
    pub blob_mem: u32,
    pub blob_flags: u32,
    pub blob_id: u64,
    pub byte_size: u64,
    pub host_res_id: u32,
    pub ctx_id: u32,
}

impl Default for ViogpuAllocationPrivateData {
    fn default() -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            version: VIOGPU_ABI_VERSION,
            flags: 0,
            target: 2, // Texture2d
            pipe_format: 1, // B8G8R8A8_UNORM
            bind_flags: (1 << 1) | (1 << 3) | (1 << 18), // RENDER_TARGET | SAMPLER_VIEW | SCANOUT
            width: 0,
            height: 0,
            depth: 1,
            array_size: 1,
            mip_levels: 1,
            sample_count: 0,
            pitch: 0,
            is_primary: 0,
            is_3d: 0,
            is_blob: 0,
            blob_mem: 0,
            blob_flags: 0,
            blob_id: 0,
            byte_size: 0,
            host_res_id: 0,
            ctx_id: 0,
        }
    }
}

/// Private driver data passed from UMD to KMD inside `DxgkDdiCreateContext`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViogpuContextPrivateData {
    pub magic: u32,
    pub version: u32,
    pub capset_id: u32,
    pub flags: u32,
    pub debug_name: [u8; 32],
}

impl Default for ViogpuContextPrivateData {
    fn default() -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            version: VIOGPU_ABI_VERSION,
            capset_id: virtio_gpu_proto::gpu::capset::VIRGL2,
            flags: 0,
            debug_name: [0; 32],
        }
    }
}

/// DMA command buffer packet opcodes queued by UMD (`pfnRenderCb`) and executed by KMD (`DxgkDdiSubmitCommand`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViogpuDmaOpcode {
    Nop = 0,
    SubmitVirgl3d = 1,
    TransferToHost3d = 2,
    TransferFromHost3d = 3,
    PresentFlush = 4,
    PagingAttachBacking = 5,
    PagingDetachBacking = 6,
}

impl ViogpuDmaOpcode {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Nop),
            1 => Some(Self::SubmitVirgl3d),
            2 => Some(Self::TransferToHost3d),
            3 => Some(Self::TransferFromHost3d),
            4 => Some(Self::PresentFlush),
            5 => Some(Self::PagingAttachBacking),
            6 => Some(Self::PagingDetachBacking),
            _ => None,
        }
    }
}

/// Header for each packet inside a WDDM DMA buffer (24 bytes, 8-byte aligned).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViogpuDmaPacketHeader {
    pub magic: u32,
    pub opcode: u32,
    pub ctx_id: u32,
    pub payload_bytes: u32,
    pub res_id: u32,
    pub flags: u32,
}

impl ViogpuDmaPacketHeader {
    pub const fn new(opcode: ViogpuDmaOpcode, ctx_id: u32, res_id: u32, payload_bytes: u32) -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            opcode: opcode as u32,
            ctx_id,
            payload_bytes,
            res_id,
            flags: 0,
        }
    }
}

impl Default for ViogpuEscapeHeader {
    fn default() -> Self {
        Self {
            magic: VIOGPU_ABI_MAGIC,
            version: VIOGPU_ABI_VERSION,
            opcode: 0,
            flags: 0,
            status: 0,
            payload_size: 0,
        }
    }
}

const _: () = {
    assert!(size_of::<ViogpuEscapeHeader>() == 24);
    assert!(size_of::<ViogpuDmaPacketHeader>() == 24);
    assert!(size_of::<ViogpuContextPrivateData>() == 48);
    assert!(size_of::<ViogpuAllocationPrivateData>() == 96);
    assert!(size_of::<ViogpuSubmitPrivateData>() == 24);
};
