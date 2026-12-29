//! OASIS VirtIO-GPU 2D, 3D (VirGL/Venus), Blob, EDID, and Cursor wire structures.
//!
//! All structures use `#[repr(C)]` matching `include/uapi/linux/virtio_gpu.h`
//! and the OASIS VirtIO 1.2/1.3 GPU Device specification (§5.7).

use core::mem::size_of;

/// Maximum number of display scanouts defined by VirtIO-GPU spec.
pub const VIRTIO_GPU_MAX_SCANOUTS: usize = 16;

/// Device config `events_read` / `events_clear` bit: display configuration changed.
pub const VIRTIO_GPU_EVENT_DISPLAY: u32 = 1 << 0;

/// Control header flags (`VirtioGpuCtrlHdr.flags`).
pub const VIRTIO_GPU_FLAG_FENCE: u32 = 1 << 0;
pub const VIRTIO_GPU_FLAG_INFO_RING_IDX: u32 = 1 << 1;

/// Resource creation 3D flags (`VirtioGpuResourceCreate3d.flags`).
pub const VIRTIO_GPU_RESOURCE_FLAG_Y_0_TOP: u32 = 1 << 0;

/// `VirtioGpuCtxCreate.context_init` capset mask.
pub const VIRTIO_GPU_CONTEXT_INIT_CAPSET_ID_MASK: u32 = 0x0000_00ff;

/// VirtIO-GPU Capset IDs.
pub mod capset {
    pub const VIRGL: u32 = 1;
    pub const VIRGL2: u32 = 2;
    pub const GFXSTREAM_VULKAN: u32 = 3;
    pub const VENUS: u32 = 4;
    pub const CROSS_DOMAIN: u32 = 5;
    pub const DRM: u32 = 6;
}

/// VirtIO-GPU Shared Memory Region IDs.
pub mod shm_id {
    pub const UNDEFINED: u8 = 0;
    pub const HOST_VISIBLE: u8 = 1;
}

/// VirtIO-GPU Blob memory location (`VirtioGpuResourceCreateBlob.blob_mem`).
pub mod blob_mem {
    pub const GUEST: u32 = 0x0001;
    pub const HOST3D: u32 = 0x0002;
    pub const HOST3D_GUEST: u32 = 0x0003;
}

/// VirtIO-GPU Blob usage flags (`VirtioGpuResourceCreateBlob.blob_flags`).
pub mod blob_flags {
    pub const USE_MAPPABLE: u32 = 0x0001;
    pub const USE_SHAREABLE: u32 = 0x0002;
    pub const USE_CROSS_DEVICE: u32 = 0x0004;
}

/// VirtIO-GPU Map Cache types (`VirtioGpuRespMapInfo.map_info`).
pub mod map_cache {
    pub const MASK: u32 = 0x0f;
    pub const NONE: u32 = 0x00;
    pub const CACHED: u32 = 0x01;
    pub const UNCACHED: u32 = 0x02;
    pub const WC: u32 = 0x03;
}

/// VirtIO-GPU control & response command types (`enum virtio_gpu_ctrl_type`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioGpuCtrlType {
    Undefined = 0,

    // 2D commands
    CmdGetDisplayInfo = 0x0100,
    CmdResourceCreate2d = 0x0101,
    CmdResourceUnref = 0x0102,
    CmdSetScanout = 0x0103,
    CmdResourceFlush = 0x0104,
    CmdTransferToHost2d = 0x0105,
    CmdResourceAttachBacking = 0x0106,
    CmdResourceDetachBacking = 0x0107,
    CmdGetCapsetInfo = 0x0108,
    CmdGetCapset = 0x0109,
    CmdGetEdid = 0x010A,
    CmdResourceAssignUuid = 0x010B,
    CmdResourceCreateBlob = 0x010C,
    CmdSetScanoutBlob = 0x010D,

    // 3D commands
    CmdCtxCreate = 0x0200,
    CmdCtxDestroy = 0x0201,
    CmdCtxAttachResource = 0x0202,
    CmdCtxDetachResource = 0x0203,
    CmdResourceCreate3d = 0x0204,
    CmdTransferToHost3d = 0x0205,
    CmdTransferFromHost3d = 0x0206,
    CmdSubmit3d = 0x0207,
    CmdResourceMapBlob = 0x0208,
    CmdResourceUnmapBlob = 0x0209,

    // Cursor commands
    CmdUpdateCursor = 0x0300,
    CmdMoveCursor = 0x0301,

    // Success responses
    RespOkNodata = 0x1100,
    RespOkDisplayInfo = 0x1101,
    RespOkCapsetInfo = 0x1102,
    RespOkCapset = 0x1103,
    RespOkEdid = 0x1104,
    RespOkResourceUuid = 0x1105,
    RespOkMapInfo = 0x1106,

    // Error responses
    RespErrUnspec = 0x1200,
    RespErrOutOfMemory = 0x1201,
    RespErrInvalidScanoutId = 0x1202,
    RespErrInvalidResourceId = 0x1203,
    RespErrInvalidContextId = 0x1204,
    RespErrInvalidParameter = 0x1205,
}

impl VirtioGpuCtrlType {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0x0100 => Some(Self::CmdGetDisplayInfo),
            0x0101 => Some(Self::CmdResourceCreate2d),
            0x0102 => Some(Self::CmdResourceUnref),
            0x0103 => Some(Self::CmdSetScanout),
            0x0104 => Some(Self::CmdResourceFlush),
            0x0105 => Some(Self::CmdTransferToHost2d),
            0x0106 => Some(Self::CmdResourceAttachBacking),
            0x0107 => Some(Self::CmdResourceDetachBacking),
            0x0108 => Some(Self::CmdGetCapsetInfo),
            0x0109 => Some(Self::CmdGetCapset),
            0x010A => Some(Self::CmdGetEdid),
            0x010B => Some(Self::CmdResourceAssignUuid),
            0x010C => Some(Self::CmdResourceCreateBlob),
            0x010D => Some(Self::CmdSetScanoutBlob),
            0x0200 => Some(Self::CmdCtxCreate),
            0x0201 => Some(Self::CmdCtxDestroy),
            0x0202 => Some(Self::CmdCtxAttachResource),
            0x0203 => Some(Self::CmdCtxDetachResource),
            0x0204 => Some(Self::CmdResourceCreate3d),
            0x0205 => Some(Self::CmdTransferToHost3d),
            0x0206 => Some(Self::CmdTransferFromHost3d),
            0x0207 => Some(Self::CmdSubmit3d),
            0x0208 => Some(Self::CmdResourceMapBlob),
            0x0209 => Some(Self::CmdResourceUnmapBlob),
            0x0300 => Some(Self::CmdUpdateCursor),
            0x0301 => Some(Self::CmdMoveCursor),
            0x1100 => Some(Self::RespOkNodata),
            0x1101 => Some(Self::RespOkDisplayInfo),
            0x1102 => Some(Self::RespOkCapsetInfo),
            0x1103 => Some(Self::RespOkCapset),
            0x1104 => Some(Self::RespOkEdid),
            0x1105 => Some(Self::RespOkResourceUuid),
            0x1106 => Some(Self::RespOkMapInfo),
            0x1200 => Some(Self::RespErrUnspec),
            0x1201 => Some(Self::RespErrOutOfMemory),
            0x1202 => Some(Self::RespErrInvalidScanoutId),
            0x1203 => Some(Self::RespErrInvalidResourceId),
            0x1204 => Some(Self::RespErrInvalidContextId),
            0x1205 => Some(Self::RespErrInvalidParameter),
            _ => None,
        }
    }

    pub fn is_ok_response(self) -> bool {
        let v = self as u32;
        (0x1100..0x1200).contains(&v)
    }
}

/// VirtIO-GPU Device Configuration Space (`struct virtio_gpu_config`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuConfig {
    pub events_read: u32,
    pub events_clear: u32,
    pub num_scanouts: u32,
    pub num_capsets: u32,
    pub blob_alignment: u32,
}

/// Common header for all VirtIO-GPU control & cursor commands and responses (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuCtrlHdr {
    pub hdr_type: u32,
    pub flags: u32,
    pub fence_id: u64,
    pub ctx_id: u32,
    pub ring_idx: u8,
    pub padding: [u8; 3],
}

impl VirtioGpuCtrlHdr {
    pub const fn new(cmd_type: VirtioGpuCtrlType) -> Self {
        Self {
            hdr_type: cmd_type as u32,
            flags: 0,
            fence_id: 0,
            ctx_id: 0,
            ring_idx: 0,
            padding: [0; 3],
        }
    }

    pub const fn with_ctx(cmd_type: VirtioGpuCtrlType, ctx_id: u32) -> Self {
        Self {
            hdr_type: cmd_type as u32,
            flags: 0,
            fence_id: 0,
            ctx_id,
            ring_idx: 0,
            padding: [0; 3],
        }
    }

    pub const fn with_fence(mut self, fence_id: u64) -> Self {
        self.flags |= VIRTIO_GPU_FLAG_FENCE;
        self.fence_id = fence_id;
        self
    }

    pub const fn with_ring_idx(mut self, ring_idx: u8) -> Self {
        self.flags |= VIRTIO_GPU_FLAG_INFO_RING_IDX;
        self.ring_idx = ring_idx;
        self
    }
}

/// 2D rectangle (`struct virtio_gpu_rect`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 3D box (`struct virtio_gpu_box`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuBox {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
}

/// Single display mode entry inside `VirtioGpuRespDisplayInfo`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuDisplayOne {
    pub r: VirtioGpuRect,
    pub enabled: u32,
    pub flags: u32,
}

/// Response to `VIRTIO_GPU_CMD_GET_DISPLAY_INFO`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuRespDisplayInfo {
    pub hdr: VirtioGpuCtrlHdr,
    pub pmodes: [VirtioGpuDisplayOne; VIRTIO_GPU_MAX_SCANOUTS],
}

impl Default for VirtioGpuRespDisplayInfo {
    fn default() -> Self {
        Self {
            hdr: VirtioGpuCtrlHdr::default(),
            pmodes: [VirtioGpuDisplayOne::default(); VIRTIO_GPU_MAX_SCANOUTS],
        }
    }
}

/// `VIRTIO_GPU_CMD_RESOURCE_CREATE_2D`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceCreate2d {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_UNREF`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceUnref {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_SET_SCANOUT`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuSetScanout {
    pub hdr: VirtioGpuCtrlHdr,
    pub r: VirtioGpuRect,
    pub scanout_id: u32,
    pub resource_id: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_FLUSH`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceFlush {
    pub hdr: VirtioGpuCtrlHdr,
    pub r: VirtioGpuRect,
    pub resource_id: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuTransferToHost2d {
    pub hdr: VirtioGpuCtrlHdr,
    pub r: VirtioGpuRect,
    pub offset: u64,
    pub resource_id: u32,
    pub padding: u32,
}

/// Backing page scatter-gather entry (`struct virtio_gpu_mem_entry`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuMemEntry {
    pub addr: u64,
    pub length: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceAttachBacking {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub nr_entries: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_DETACH_BACKING`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceDetachBacking {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_GET_CAPSET_INFO`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuGetCapsetInfo {
    pub hdr: VirtioGpuCtrlHdr,
    pub capset_index: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_RESP_OK_CAPSET_INFO`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuRespCapsetInfo {
    pub hdr: VirtioGpuCtrlHdr,
    pub capset_id: u32,
    pub capset_max_version: u32,
    pub capset_max_size: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_GET_CAPSET`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuGetCapset {
    pub hdr: VirtioGpuCtrlHdr,
    pub capset_id: u32,
    pub capset_version: u32,
}

/// `VIRTIO_GPU_CMD_GET_EDID`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuGetEdid {
    pub hdr: VirtioGpuCtrlHdr,
    pub scanout: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_RESP_OK_EDID`
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuRespEdid {
    pub hdr: VirtioGpuCtrlHdr,
    pub size: u32,
    pub padding: u32,
    pub edid: [u8; 1024],
}

impl Default for VirtioGpuRespEdid {
    fn default() -> Self {
        Self {
            hdr: VirtioGpuCtrlHdr::default(),
            size: 0,
            padding: 0,
            edid: [0; 1024],
        }
    }
}

/// `VIRTIO_GPU_CMD_RESOURCE_ASSIGN_UUID`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceAssignUuid {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_RESP_OK_RESOURCE_UUID`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuRespResourceUuid {
    pub hdr: VirtioGpuCtrlHdr,
    pub uuid: [u8; 16],
}

/// `VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceCreateBlob {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub blob_mem: u32,
    pub blob_flags: u32,
    pub nr_entries: u32,
    pub blob_id: u64,
    pub size: u64,
}

/// `VIRTIO_GPU_CMD_SET_SCANOUT_BLOB`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuSetScanoutBlob {
    pub hdr: VirtioGpuCtrlHdr,
    pub r: VirtioGpuRect,
    pub scanout_id: u32,
    pub resource_id: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub padding: u32,
    pub strides: [u32; 4],
    pub offsets: [u32; 4],
}

/// `VIRTIO_GPU_CMD_CTX_CREATE`
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuCtxCreate {
    pub hdr: VirtioGpuCtrlHdr,
    pub nlen: u32,
    pub context_init: u32,
    pub debug_name: [u8; 64],
}

impl Default for VirtioGpuCtxCreate {
    fn default() -> Self {
        Self {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdCtxCreate),
            nlen: 0,
            context_init: 0,
            debug_name: [0; 64],
        }
    }
}

impl VirtioGpuCtxCreate {
    pub fn new(ctx_id: u32, capset_id: u32, name: &str) -> Self {
        let mut cmd = Self {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxCreate, ctx_id),
            nlen: 0,
            context_init: capset_id & VIRTIO_GPU_CONTEXT_INIT_CAPSET_ID_MASK,
            debug_name: [0; 64],
        };
        let bytes = name.as_bytes();
        let len = if bytes.len() > 64 { 64 } else { bytes.len() };
        cmd.debug_name[..len].copy_from_slice(&bytes[..len]);
        cmd.nlen = len as u32;
        cmd
    }
}

/// `VIRTIO_GPU_CMD_CTX_DESTROY`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuCtxDestroy {
    pub hdr: VirtioGpuCtrlHdr,
}

/// `VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE` / `VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuCtxResource {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_CREATE_3D`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceCreate3d {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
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
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D` / `VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuTransferHost3d {
    pub hdr: VirtioGpuCtrlHdr,
    pub box3d: VirtioGpuBox,
    pub offset: u64,
    pub resource_id: u32,
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
}

/// `VIRTIO_GPU_CMD_SUBMIT_3D` (followed by `size` bytes of 3D command buffer)
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuCmdSubmit {
    pub hdr: VirtioGpuCtrlHdr,
    pub size: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceMapBlob {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
    pub offset: u64,
}

/// `VIRTIO_GPU_RESP_OK_MAP_INFO`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuRespMapInfo {
    pub hdr: VirtioGpuCtrlHdr,
    pub map_info: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuResourceUnmapBlob {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub padding: u32,
}

/// Cursor position (`struct virtio_gpu_cursor_pos`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuCursorPos {
    pub scanout_id: u32,
    pub x: u32,
    pub y: u32,
    pub padding: u32,
}

/// `VIRTIO_GPU_CMD_UPDATE_CURSOR` / `VIRTIO_GPU_CMD_MOVE_CURSOR`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioGpuUpdateCursor {
    pub hdr: VirtioGpuCtrlHdr,
    pub pos: VirtioGpuCursorPos,
    pub resource_id: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub padding: u32,
}

// Compile-time wire size verification against `include/uapi/linux/virtio_gpu.h`.
const _: () = {
    assert!(size_of::<VirtioGpuConfig>() == 20);
    assert!(size_of::<VirtioGpuCtrlHdr>() == 24);
    assert!(size_of::<VirtioGpuRect>() == 16);
    assert!(size_of::<VirtioGpuBox>() == 24);
    assert!(size_of::<VirtioGpuDisplayOne>() == 24);
    assert!(size_of::<VirtioGpuRespDisplayInfo>() == 24 + 16 * 24);
    assert!(size_of::<VirtioGpuResourceCreate2d>() == 40);
    assert!(size_of::<VirtioGpuResourceUnref>() == 32);
    assert!(size_of::<VirtioGpuSetScanout>() == 48);
    assert!(size_of::<VirtioGpuResourceFlush>() == 48);
    assert!(size_of::<VirtioGpuTransferToHost2d>() == 56);
    assert!(size_of::<VirtioGpuMemEntry>() == 16);
    assert!(size_of::<VirtioGpuResourceAttachBacking>() == 32);
    assert!(size_of::<VirtioGpuResourceDetachBacking>() == 32);
    assert!(size_of::<VirtioGpuGetCapsetInfo>() == 32);
    assert!(size_of::<VirtioGpuRespCapsetInfo>() == 40);
    assert!(size_of::<VirtioGpuGetCapset>() == 32);
    assert!(size_of::<VirtioGpuGetEdid>() == 32);
    assert!(size_of::<VirtioGpuRespEdid>() == 24 + 8 + 1024);
    assert!(size_of::<VirtioGpuResourceAssignUuid>() == 32);
    assert!(size_of::<VirtioGpuRespResourceUuid>() == 40);
    assert!(size_of::<VirtioGpuResourceCreateBlob>() == 56);
    assert!(size_of::<VirtioGpuSetScanoutBlob>() == 96);
    assert!(size_of::<VirtioGpuCtxCreate>() == 96);
    assert!(size_of::<VirtioGpuCtxDestroy>() == 24);
    assert!(size_of::<VirtioGpuCtxResource>() == 32);
    assert!(size_of::<VirtioGpuResourceCreate3d>() == 72);
    assert!(size_of::<VirtioGpuTransferHost3d>() == 72);
    assert!(size_of::<VirtioGpuCmdSubmit>() == 32);
    assert!(size_of::<VirtioGpuResourceMapBlob>() == 40);
    assert!(size_of::<VirtioGpuRespMapInfo>() == 32);
    assert!(size_of::<VirtioGpuResourceUnmapBlob>() == 32);
    assert!(size_of::<VirtioGpuCursorPos>() == 16);
    assert!(size_of::<VirtioGpuUpdateCursor>() == 56);
};
