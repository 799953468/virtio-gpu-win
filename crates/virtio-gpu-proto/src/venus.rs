//! Venus (Vulkan-over-VirtIO-GPU) protocol definitions and shared-memory ring framing.
//!
//! Used when the host exposes `VIRTIO_GPU_F_CONTEXT_INIT` + `VIRTIO_GPU_F_RESOURCE_BLOB`
//! and `VIRTIO_GPU_CAPSET_VENUS` (`capset_id = 4`).

use core::mem::size_of;

/// Venus protocol wire format version supported by this driver.
pub const VENUS_WIRE_FORMAT_VERSION: u32 = 1;

/// `virgl_renderer_capset_venus` returned by `VIRTIO_GPU_CMD_GET_CAPSET` for `CAPSET_VENUS`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VenusCapset {
    pub wire_format_version: u32,
    pub vk_xml_version: u32,
    pub vk_ext_command_serialization_spec_version: u32,
    pub vk_mesa_venus_protocol_spec_version: u32,
    pub supports_blob_id_0: u32,
    pub vk_ext_command_serialization_str_size: u32,
    pub allow_vk_wait_syncs: u32,
    pub supports_multiple_timelines: u32,
    pub supports_large_pnext_struct: u32,
    pub reserved: [u32; 7],
}

/// Shared-memory ring control offsets for `vkSetReplyCommandStreamMESA` / Venus ring.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VenusRingLayout {
    pub head_offset: u32,
    pub tail_offset: u32,
    pub status_offset: u32,
    pub buffer_offset: u32,
    pub buffer_size: u32,
    pub extra_offset: u32,
    pub extra_size: u32,
    pub shmem_size: u32,
}

impl VenusRingLayout {
    /// Computes standard page-aligned Venus ring offsets for a given power-of-two `buffer_size`.
    pub const fn compute(buffer_size: u32, extra_size: u32) -> Option<Self> {
        if buffer_size == 0 || (buffer_size & (buffer_size - 1)) != 0 {
            return None;
        }
        let head_offset = 0;
        let tail_offset = 64;
        let status_offset = 128;
        let buffer_offset = 4096;
        let extra_offset = buffer_offset + buffer_size;
        let shmem_size = extra_offset + extra_size;
        Some(Self {
            head_offset,
            tail_offset,
            status_offset,
            buffer_offset,
            buffer_size,
            extra_offset,
            extra_size,
            shmem_size,
        })
    }
}

/// Venus ring status bits stored at `status_offset`.
pub mod venus_ring_status {
    pub const IDLE: u32 = 1 << 0;
    pub const FATAL: u32 = 1 << 1;
    pub const ALIVE: u32 = 1 << 2;
}

/// Selected `VK_EXT_command_serialization` / `VK_MESA_venus_protocol` command types.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VenusCommandType {
    SetReplyCommandStreamMesa = 1000384000,
    SeekReplyCommandStreamMesa = 1000384001,
    ExecuteCommandStreamsMesa = 1000384002,
    CreateRingMesa = 1000384003,
    DestroyRingMesa = 1000384004,
    NotifyRingMesa = 1000384005,
    WriteRingExtraMesa = 1000384006,
    GetMemoryResourcePropertiesMesa = 1000384007,
    ResetRingIdleMesa = 1000384008,
    CreateInstance = 0,
    DestroyInstance = 1,
    EnumeratePhysicalDevices = 2,
    GetPhysicalDeviceProperties = 5,
    GetPhysicalDeviceQueueFamilyProperties = 6,
    GetPhysicalDeviceMemoryProperties = 7,
    CreateDevice = 9,
    DestroyDevice = 10,
}

/// Header for a serialized Venus command stream packet.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VenusCsHeader {
    pub command_type: u32,
    pub command_flags: u32,
    pub payload_size: u32,
    pub seqno: u32,
}

const _: () = {
    assert!(size_of::<VenusCapset>() == 64);
    assert!(size_of::<VenusRingLayout>() == 32);
    assert!(size_of::<VenusCsHeader>() == 16);
};
