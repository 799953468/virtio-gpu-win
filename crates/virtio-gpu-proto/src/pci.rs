//! OASIS VirtIO 1.2 / 1.3 PCI Modern Transport definitions (Section 4.1.4).

use core::mem::size_of;

/// Red Hat / VirtIO PCI Vendor ID.
pub const VIRTIO_PCI_VENDOR_ID: u16 = 0x1AF4;

/// Modern VirtIO-GPU PCI Device ID (`0x1040 + 16`).
pub const VIRTIO_PCI_DEVICE_ID_GPU: u16 = 0x1050;

/// VirtIO Subsystem ID for GPU devices.
pub const VIRTIO_ID_GPU: u16 = 16;

/// PCI Capability ID for Vendor-Specific capability (used by VirtIO PCI modern caps).
pub const PCI_CAP_ID_VNDR: u8 = 0x09;

/// Standard PCI configuration header offsets.
pub const PCI_CFG_VENDOR_ID: u16 = 0x00;
pub const PCI_CFG_DEVICE_ID: u16 = 0x02;
pub const PCI_CFG_COMMAND: u16 = 0x04;
pub const PCI_CFG_STATUS: u16 = 0x06;
pub const PCI_CFG_BAR0: u16 = 0x10;
pub const PCI_CFG_CAP_PTR: u16 = 0x34;

/// PCI Status register bit indicating Capabilities List presence.
pub const PCI_STATUS_CAP_LIST: u16 = 0x0010;

/// VirtIO PCI capability `cfg_type` values.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioPciCapType {
    /// Common configuration (`virtio_pci_common_cfg`).
    CommonCfg = 1,
    /// Notifications (`virtio_pci_notify_cap`).
    NotifyCfg = 2,
    /// ISR Status (single byte read-to-clear).
    IsrCfg = 3,
    /// Device-specific configuration (`virtio_gpu_config`).
    DeviceCfg = 4,
    /// PCI configuration access fallback.
    PciCfg = 5,
    /// Shared memory region (`virtio_pci_cap64`, used for host-visible GPU blobs).
    SharedMemoryCfg = 8,
    /// Vendor-specific data.
    VendorCfg = 9,
}

impl VirtioPciCapType {
    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            1 => Some(Self::CommonCfg),
            2 => Some(Self::NotifyCfg),
            3 => Some(Self::IsrCfg),
            4 => Some(Self::DeviceCfg),
            5 => Some(Self::PciCfg),
            8 => Some(Self::SharedMemoryCfg),
            9 => Some(Self::VendorCfg),
            _ => None,
        }
    }
}

/// VirtIO Device Status register bitflags (VirtIO 1.2 §2.1).
pub mod device_status {
    pub const RESET: u8 = 0x00;
    pub const ACKNOWLEDGE: u8 = 0x01;
    pub const DRIVER: u8 = 0x02;
    pub const DRIVER_OK: u8 = 0x04;
    pub const FEATURES_OK: u8 = 0x08;
    pub const DEVICE_NEEDS_RESET: u8 = 0x40;
    pub const FAILED: u8 = 0x80;
}

/// VirtIO ISR Status bits (VirtIO 1.2 §4.1.4.5).
pub mod isr_status {
    /// Queue interrupt (used buffer notification).
    pub const QUEUE_INTERRUPT: u8 = 0x01;
    /// Device configuration change interrupt (e.g., display resolution hotplug).
    pub const CONFIG_INTERRUPT: u8 = 0x02;
}

/// VirtIO transport & GPU feature bits.
pub mod features {
    // Device-specific VirtIO-GPU features (bits 0..23)
    /// 3D VirGL support (`VIRTIO_GPU_CMD_CTX_*`, `VIRTIO_GPU_CMD_*_3D`).
    pub const VIRTIO_GPU_F_VIRGL: u64 = 1 << 0;
    /// EDID query support (`VIRTIO_GPU_CMD_GET_EDID`).
    pub const VIRTIO_GPU_F_EDID: u64 = 1 << 1;
    /// Cross-device resource UUID assignment.
    pub const VIRTIO_GPU_F_RESOURCE_UUID: u64 = 1 << 2;
    /// Zero-copy blob resources (`VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB`).
    pub const VIRTIO_GPU_F_RESOURCE_BLOB: u64 = 1 << 3;
    /// Multi-capset context initialization (VirGL2, Venus/Vulkan, Cross-Domain).
    pub const VIRTIO_GPU_F_CONTEXT_INIT: u64 = 1 << 4;
    /// Valid `blob_alignment` field in device config.
    pub const VIRTIO_GPU_F_BLOB_ALIGNMENT: u64 = 1 << 5;

    // Transport generic features (bits 24..63)
    pub const VIRTIO_F_RING_INDIRECT_DESC: u64 = 1 << 28;
    pub const VIRTIO_F_RING_EVENT_IDX: u64 = 1 << 29;
    pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
    pub const VIRTIO_F_ACCESS_PLATFORM: u64 = 1 << 33;
    pub const VIRTIO_F_RING_PACKED: u64 = 1 << 34;
}

/// VirtIO-GPU virtqueue indices.
pub const VIRTIO_GPU_QUEUE_CONTROL: u16 = 0;
pub const VIRTIO_GPU_QUEUE_CURSOR: u16 = 1;

/// Standard VirtIO PCI Vendor-Specific Capability header (`struct virtio_pci_cap`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioPciCap {
    pub cap_vndr: u8,
    pub cap_next: u8,
    pub cap_len: u8,
    pub cfg_type: u8,
    pub bar: u8,
    pub id: u8,
    pub padding: [u8; 2],
    pub offset: u32,
    pub length: u32,
}

/// VirtIO PCI Notify Capability (`struct virtio_pci_notify_cap`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioPciNotifyCap {
    pub cap: VirtioPciCap,
    pub notify_off_multiplier: u32,
}

/// VirtIO PCI 64-bit Shared Memory Capability (`struct virtio_pci_cap64`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioPciCap64 {
    pub cap: VirtioPciCap,
    pub offset_hi: u32,
    pub length_hi: u32,
}

impl VirtioPciCap64 {
    pub fn offset_u64(&self) -> u64 {
        (self.cap.offset as u64) | ((self.offset_hi as u64) << 32)
    }

    pub fn length_u64(&self) -> u64 {
        (self.cap.length as u64) | ((self.length_hi as u64) << 32)
    }
}

/// VirtIO PCI Common Configuration MMIO structure (`struct virtio_pci_common_cfg`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct VirtioPciCommonCfg {
    pub device_feature_select: u32,
    pub device_feature: u32,
    pub driver_feature_select: u32,
    pub driver_feature: u32,
    pub config_msix_vector: u16,
    pub num_queues: u16,
    pub device_status: u8,
    pub config_generation: u8,

    // Per-queue fields (selected via `queue_select`)
    pub queue_select: u16,
    pub queue_size: u16,
    pub queue_msix_vector: u16,
    pub queue_enable: u16,
    pub queue_notify_off: u16,
    pub queue_desc_lo: u32,
    pub queue_desc_hi: u32,
    pub queue_driver_lo: u32,
    pub queue_driver_hi: u32,
    pub queue_device_lo: u32,
    pub queue_device_hi: u32,
}

/// Byte offsets into `VirtioPciCommonCfg` for MMIO register reads/writes.
pub mod common_cfg_offset {
    pub const DEVICE_FEATURE_SELECT: usize = 0x00;
    pub const DEVICE_FEATURE: usize = 0x04;
    pub const DRIVER_FEATURE_SELECT: usize = 0x08;
    pub const DRIVER_FEATURE: usize = 0x0C;
    pub const CONFIG_MSIX_VECTOR: usize = 0x10;
    pub const NUM_QUEUES: usize = 0x12;
    pub const DEVICE_STATUS: usize = 0x14;
    pub const CONFIG_GENERATION: usize = 0x15;
    pub const QUEUE_SELECT: usize = 0x16;
    pub const QUEUE_SIZE: usize = 0x18;
    pub const QUEUE_MSIX_VECTOR: usize = 0x1A;
    pub const QUEUE_ENABLE: usize = 0x1C;
    pub const QUEUE_NOTIFY_OFF: usize = 0x1E;
    pub const QUEUE_DESC_LO: usize = 0x20;
    pub const QUEUE_DESC_HI: usize = 0x24;
    pub const QUEUE_DRIVER_LO: usize = 0x28;
    pub const QUEUE_DRIVER_HI: usize = 0x2C;
    pub const QUEUE_DEVICE_LO: usize = 0x30;
    pub const QUEUE_DEVICE_HI: usize = 0x34;
}

/// Parsed BAR region descriptor discovered from PCI capabilities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioBarRegion {
    pub bar: u8,
    pub id: u8,
    pub offset: u64,
    pub length: u64,
}

/// Complete set of VirtIO PCI capabilities discovered during device enumeration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioPciCapabilities {
    pub common_cfg: Option<VirtioBarRegion>,
    pub notify_cfg: Option<VirtioBarRegion>,
    pub notify_off_multiplier: u32,
    pub isr_cfg: Option<VirtioBarRegion>,
    pub device_cfg: Option<VirtioBarRegion>,
    pub shm_host_visible: Option<VirtioBarRegion>,
}

const _: () = {
    assert!(size_of::<VirtioPciCap>() == 16);
    assert!(size_of::<VirtioPciNotifyCap>() == 20);
    assert!(size_of::<VirtioPciCap64>() == 24);
    assert!(size_of::<VirtioPciCommonCfg>() == 56);
};
