//! Core VirtIO-GPU 3D (VirGL / Venus / Blob) device engine.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::mem::size_of;

use viogpu_abi::{ViogpuDmaOpcode, ViogpuDmaPacketHeader, VIOGPU_ABI_MAGIC};
use virtio_gpu_proto::gpu::*;
use virtio_gpu_proto::pci::*;
use virtio_gpu_proto::virtqueue::*;

use crate::bus::{DmaAllocation, VirtioBusError, VirtioHardwareBus};

/// Errors produced by `VirtioGpuDevice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceError {
    Bus(VirtioBusError),
    Virtqueue(VirtqueueError),
    MissingCapability(&'static str),
    FeatureNegotiationFailed,
    DeviceRejectedCommand(u32),
    InvalidResponseType(u32),
    CommandTimeout,
    NotSupported,
    InvalidParameter,
    NotFound,
    OutOfShmSpace,
}

impl From<VirtioBusError> for DeviceError {
    fn from(e: VirtioBusError) -> Self {
        Self::Bus(e)
    }
}

impl From<VirtqueueError> for DeviceError {
    fn from(e: VirtqueueError) -> Self {
        Self::Virtqueue(e)
    }
}

/// Cached capset blob queried from the host renderer during device initialization.
#[derive(Debug, Clone)]
pub struct CapsetEntry {
    pub capset_id: u32,
    pub max_version: u32,
    pub max_size: u32,
    pub data: Vec<u8>,
}

/// Tracked 3D context created on the host renderer (`VIRTIO_GPU_CMD_CTX_CREATE`).
#[derive(Debug, Clone)]
pub struct GpuContext {
    pub ctx_id: u32,
    pub capset_id: u32,
    /// Per-resource attachment reference counts (`res_id -> attach_count`) so opening and
    /// closing multiple shared handles to the same host resource on one context never
    /// prematurely detaches the resource while another handle is still live.
    pub attached_resources: BTreeMap<u32, u32>,
}

/// Tracked 2D, 3D, or Blob GPU resource.
#[derive(Debug, Clone)]
pub struct GpuResource {
    pub res_id: u32,
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub is_3d: bool,
    pub is_blob: bool,
    /// `true` once a WDDM `ViogpuAllocationHandle` owns this resource's destruction lifetime.
    pub kmd_alloc_owned: bool,
    pub byte_size: u64,
    pub backing: Vec<DmaAllocation>,
    /// VirtIO fence ID of the most recently submitted `TRANSFER_TO_HOST_3D` reading `backing`.
    /// Must complete before `backing` is overwritten in place by another `TransferToHost3d`.
    pub last_transfer_to_host_fence: u64,
    pub shm_offset: Option<u64>,
    pub shm_mapped_size: u64,
    pub shm_cache_type: u32,
}

/// Per-scanout active display state.
#[derive(Debug, Clone)]
pub struct ScanoutState {
    pub scanout_id: u32,
    pub enabled: bool,
    pub rect: VirtioGpuRect,
    pub active_res_id: u32,
    pub edid: Vec<u8>,
}

/// Fence completion notification produced when draining used virtqueue entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletedFence {
    pub virtio_fence_id: u64,
    pub wddm_submission_fence: Option<u32>,
}

/// Byte size of the `VirtioGpuCmdSubmit` header preceding the VirGL/Venus payload.
pub const SUBMIT_3D_HEADER_SIZE: usize = size_of::<VirtioGpuCmdSubmit>();

const POOL_DMA_SMALL_SIZE: usize = 4 * 1024;
const POOL_DMA_MEDIUM_SIZE: usize = 68 * 1024;
const POOL_DMA_LARGE_SIZE: usize = 260 * 1024;

/// In-flight async fenced request tracking (so temporary DMA buffers and deferred resource
/// backing pages are reclaimed safely once QEMU finishes processing the virtqueue chain).
struct InFlightSubmission {
    virtio_fence_id: u64,
    wddm_submission_fence: Option<u32>,
    /// Primary DMA buffer (combined cmd+resp for async, or timed-out dynamic sync cmd buffer).
    dma: Option<DmaAllocation>,
    /// Optional secondary DMA buffer (timed-out dynamic sync response buffer).
    extra_dma: Option<DmaAllocation>,
    /// Resource backing DMA pages held alive until `VIRTIO_GPU_CMD_RESOURCE_UNREF` completes.
    deferred_free_backing: Vec<DmaAllocation>,
}

/// Complete VirtIO-GPU 3D device driver state machine.
pub struct VirtioGpuDevice<B: VirtioHardwareBus> {
    pub bus: B,
    pub caps: VirtioPciCapabilities,
    pub negotiated_features: u64,
    pub config: VirtioGpuConfig,
    controlq: SplitVirtqueue,
    controlq_dma: DmaAllocation,
    cursorq: SplitVirtqueue,
    cursorq_dma: DmaAllocation,
    pub scanouts: Vec<ScanoutState>,
    pub capsets: Vec<CapsetEntry>,
    pub contexts: BTreeMap<u32, GpuContext>,
    pub resources: BTreeMap<u32, GpuResource>,
    next_ctx_id: u32,
    next_res_id: u32,
    next_fence_id: u64,
    pub last_completed_fence: u64,
    pub last_completed_wddm_fence: u32,
    shm_cursor: u64,
    /// Sorted, non-overlapping free `(offset, size)` intervals reclaimed by `unmap_blob`.
    shm_free_ranges: Vec<(u64, u64)>,
    /// O(1) direct-indexed in-flight table keyed by `controlq` head descriptor index.
    in_flight_slots: Box<[Option<InFlightSubmission>]>,
    in_flight_count: usize,
    last_in_flight_head: u16,
    /// Number of in-flight `controlq` entries currently carrying a linked WDDM `SubmissionFenceId`.
    /// Tracked separately from `in_flight_count` so unrelated `DxgkDdiEscape` traffic never blocks
    /// WDDM preemption (`DXGK_INTERRUPT_DMA_PREEMPTED`) or fence retirement into `LKD_0x141_Tdr:6`.
    wddm_in_flight_count: u32,
    /// Pooled DMA command buffers (4 KiB / 68 KiB / 260 KiB) eliminating per-command
    /// `MmAllocateContiguousMemory`/`MmFreeContiguousMemory` PFN locks and TLB shootdown IPIs.
    free_dma_4k: Vec<DmaAllocation>,
    free_dma_68k: Vec<DmaAllocation>,
    free_dma_260k: Vec<DmaAllocation>,
    /// Reusable bounce buffers for synchronous control commands (16 KiB each) and cursor commands (4 KiB).
    sync_cmd_dma: DmaAllocation,
    sync_resp_dma: DmaAllocation,
    /// Token of a timed-out sync command still referencing `sync_cmd_dma`/`sync_resp_dma`, if any.
    sync_dma_in_flight_token: Option<u64>,
    cursor_cmd_dma: DmaAllocation,
    /// Next 64-byte slot (`0..64`) inside the 4 KiB `cursor_cmd_dma` ring for lock-free async cursor updates.
    cursor_ring_slot: u8,
    /// `false` during `PASSIVE_LEVEL` `StartDevice` initialization (allows up to 3s for cold
    /// QEMU `virglrenderer` startup), `true` once runtime operation begins (200ms DPC-safe cap).
    init_complete: bool,
}

impl<B: VirtioHardwareBus> VirtioGpuDevice<B> {
    /// Performs the complete OASIS VirtIO 1.2 PCI initialization, feature negotiation,
    /// virtqueue setup, and initial VirtIO-GPU display/EDID/capset discovery.
    ///
    /// Returns a heap-allocated `Box<Self>` so callers in Windows Ring 0 never place the
    /// device state on the 24 KiB kernel stack.
    pub fn init(mut bus: B) -> Result<Box<Self>, DeviceError> {
        let caps = Self::discover_pci_capabilities(&bus)?;
        let common = caps
            .common_cfg
            .ok_or(DeviceError::MissingCapability("COMMON_CFG"))?;
        let notify = caps
            .notify_cfg
            .ok_or(DeviceError::MissingCapability("NOTIFY_CFG"))?;
        let _isr = caps
            .isr_cfg
            .ok_or(DeviceError::MissingCapability("ISR_CFG"))?;
        let dev_cfg = caps
            .device_cfg
            .ok_or(DeviceError::MissingCapability("DEVICE_CFG"))?;

        // Ensure PCI Memory Space (0x0002) and Bus Master (0x0004) are enabled before any
        // virtqueue DMA; `BasicDisplay` / PnP device handoff may leave Bus Master cleared.
        if let Ok(pci_cmd) = bus.pci_read_u16(0x04) {
            if (pci_cmd & 0x0006) != 0x0006 {
                let _ = bus.pci_write_u16(0x04, pci_cmd | 0x0006);
            }
        }

        // 1. Reset device and wait for `device_status == 0` readback (VirtIO 1.1 Spec §4.1.4.3.2)
        bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            device_status::RESET,
        )?;
        for _ in 0..10_000 {
            if bus.bar_read_u8(
                common.bar,
                common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            )? == 0
            {
                break;
            }
            bus.stall_us(10);
        }

        // 2. ACKNOWLEDGE | DRIVER
        bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            device_status::ACKNOWLEDGE,
        )?;
        bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            device_status::ACKNOWLEDGE | device_status::DRIVER,
        )?;

        // 3. Read 64-bit device features
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_FEATURE_SELECT as u64,
            0,
        )?;
        let feat_lo = bus.bar_read_u32(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_FEATURE as u64,
        )? as u64;
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_FEATURE_SELECT as u64,
            1,
        )?;
        let feat_hi = bus.bar_read_u32(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_FEATURE as u64,
        )? as u64;
        let device_features = feat_lo | (feat_hi << 32);

        let desired_features = features::VIRTIO_F_VERSION_1
            | features::VIRTIO_GPU_F_VIRGL
            | features::VIRTIO_GPU_F_EDID
            | features::VIRTIO_GPU_F_RESOURCE_UUID
            | features::VIRTIO_GPU_F_RESOURCE_BLOB
            | features::VIRTIO_GPU_F_CONTEXT_INIT
            | features::VIRTIO_GPU_F_BLOB_ALIGNMENT;

        let negotiated_features = device_features & desired_features;
        if (negotiated_features & features::VIRTIO_F_VERSION_1) == 0 {
            Self::mark_failed(&bus, common);
            return Err(DeviceError::FeatureNegotiationFailed);
        }

        // Write accepted features
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DRIVER_FEATURE_SELECT as u64,
            0,
        )?;
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DRIVER_FEATURE as u64,
            (negotiated_features & 0xffff_ffff) as u32,
        )?;
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DRIVER_FEATURE_SELECT as u64,
            1,
        )?;
        bus.bar_write_u32(
            common.bar,
            common.offset + common_cfg_offset::DRIVER_FEATURE as u64,
            (negotiated_features >> 32) as u32,
        )?;

        // 4. FEATURES_OK and verify
        let status_feat =
            device_status::ACKNOWLEDGE | device_status::DRIVER | device_status::FEATURES_OK;
        bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            status_feat,
        )?;
        let readback = bus.bar_read_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
        )?;
        if (readback & device_status::FEATURES_OK) == 0 {
            Self::mark_failed(&bus, common);
            return Err(DeviceError::FeatureNegotiationFailed);
        }

        // 5. Setup controlq (0) and cursorq (1), suppressing interrupts during synchronous init polling
        let (mut controlq, controlq_dma) =
            Self::setup_virtqueue(&mut bus, common, VIRTIO_GPU_QUEUE_CONTROL)?;
        controlq.set_interrupts_enabled(false);
        let (mut cursorq, cursorq_dma) =
            match Self::setup_virtqueue(&mut bus, common, VIRTIO_GPU_QUEUE_CURSOR) {
                Ok(pair) => pair,
                Err(e) => {
                    Self::reset_device(&bus, common);
                    bus.free_dma(controlq_dma);
                    return Err(e);
                }
            };
        cursorq.set_interrupts_enabled(false);

        // 6. Set DRIVER_OK
        if let Err(e) = bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            status_feat | device_status::DRIVER_OK,
        ) {
            Self::reset_device(&bus, common);
            bus.free_dma(controlq_dma);
            bus.free_dma(cursorq_dma);
            return Err(DeviceError::Bus(e));
        }

        // 7. Read VirtIO-GPU device config (guarding optional blob_alignment against short DEVICE_CFG)
        let config_res: Result<VirtioGpuConfig, VirtioBusError> = (|| {
            Ok(VirtioGpuConfig {
                events_read: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset)?,
                events_clear: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 4)?,
                num_scanouts: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 8)?,
                num_capsets: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 12)?,
                blob_alignment: if (negotiated_features & features::VIRTIO_GPU_F_BLOB_ALIGNMENT)
                    != 0
                    && dev_cfg.length >= 20
                {
                    bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 16)
                        .unwrap_or(4096)
                        .max(4096)
                        .next_power_of_two()
                } else {
                    4096
                },
            })
        })();
        let config = match config_res {
            Ok(c) => c,
            Err(e) => {
                Self::reset_device(&bus, common);
                bus.free_dma(controlq_dma);
                bus.free_dma(cursorq_dma);
                return Err(DeviceError::Bus(e));
            }
        };

        let _ = notify;
        let sync_cmd_dma = match bus.alloc_dma(16 * 1024) {
            Ok(d) => d,
            Err(e) => {
                Self::reset_device(&bus, common);
                bus.free_dma(controlq_dma);
                bus.free_dma(cursorq_dma);
                return Err(DeviceError::Bus(e));
            }
        };
        let sync_resp_dma = match bus.alloc_dma(16 * 1024) {
            Ok(d) => d,
            Err(e) => {
                Self::reset_device(&bus, common);
                bus.free_dma(sync_cmd_dma);
                bus.free_dma(controlq_dma);
                bus.free_dma(cursorq_dma);
                return Err(DeviceError::Bus(e));
            }
        };
        let cursor_cmd_dma = match bus.alloc_dma(4096) {
            Ok(d) => d,
            Err(e) => {
                Self::reset_device(&bus, common);
                bus.free_dma(sync_cmd_dma);
                bus.free_dma(sync_resp_dma);
                bus.free_dma(controlq_dma);
                bus.free_dma(cursorq_dma);
                return Err(DeviceError::Bus(e));
            }
        };

        let mut free_dma_4k = Vec::with_capacity(64);
        for _ in 0..8 {
            if let Ok(d) = bus.alloc_dma(POOL_DMA_SMALL_SIZE) {
                free_dma_4k.push(d);
            }
        }

        let controlq_len = controlq.queue_size() as usize;
        let mut in_flight_vec = Vec::with_capacity(controlq_len);
        for _ in 0..controlq_len {
            in_flight_vec.push(None);
        }

        let mut dev = Box::new(Self {
            bus,
            caps,
            negotiated_features,
            config,
            controlq,
            controlq_dma,
            cursorq,
            cursorq_dma,
            scanouts: Vec::new(),
            capsets: Vec::new(),
            contexts: BTreeMap::new(),
            resources: BTreeMap::new(),
            next_ctx_id: 1,
            next_res_id: 1,
            next_fence_id: 1,
            last_completed_fence: 0,
            last_completed_wddm_fence: 0,
            shm_cursor: 0,
            shm_free_ranges: Vec::new(),
            in_flight_slots: in_flight_vec.into_boxed_slice(),
            in_flight_count: 0,
            last_in_flight_head: 0,
            wddm_in_flight_count: 0,
            free_dma_4k,
            free_dma_68k: Vec::with_capacity(16),
            free_dma_260k: Vec::with_capacity(4),
            sync_cmd_dma,
            sync_resp_dma,
            sync_dma_in_flight_token: None,
            cursor_cmd_dma,
            cursor_ring_slot: 0,
            init_complete: false,
        });

        // 8. Query display info, EDID, and 3D capsets (VirGL/VirGL2/Venus)
        dev.refresh_display_info()?;
        if dev.supports_edid() {
            let _ = dev.refresh_edids();
        }
        if dev.supports_virgl() && dev.config.num_capsets > 0 {
            let _ = dev.discover_capsets();
        }

        // Clear any pending ISR raised during init and enable virtqueue interrupts for runtime operation.
        let _ = dev.read_isr_status();
        dev.controlq.set_interrupts_enabled(true);
        dev.cursorq.set_interrupts_enabled(true);
        dev.init_complete = true;

        Ok(dev)
    }

    fn mark_failed(bus: &B, common: VirtioBarRegion) {
        let _ = bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            device_status::FAILED,
        );
    }

    fn reset_device(bus: &B, common: VirtioBarRegion) {
        let _ = bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            device_status::RESET,
        );
        for _ in 0..5_000 {
            if bus
                .bar_read_u8(
                    common.bar,
                    common.offset + common_cfg_offset::DEVICE_STATUS as u64,
                )
                .unwrap_or(0)
                == 0
            {
                break;
            }
            bus.stall_us(10);
        }
    }

    fn discover_pci_capabilities(bus: &B) -> Result<VirtioPciCapabilities, DeviceError> {
        let status = bus.pci_read_u16(PCI_CFG_STATUS)?;
        if (status & PCI_STATUS_CAP_LIST) == 0 {
            return Err(DeviceError::MissingCapability("PCI_CAP_LIST"));
        }

        let mut caps = VirtioPciCapabilities::default();
        let mut ptr = bus.pci_read_u8(PCI_CFG_CAP_PTR)? & 0xFC;
        let mut guard = 0u32;

        while ptr != 0 && guard < 64 {
            guard += 1;
            let cap_id = bus.pci_read_u8(ptr as u16)?;
            let next = bus.pci_read_u8(ptr as u16 + 1)? & 0xFC;
            let cap_len = bus.pci_read_u8(ptr as u16 + 2)?;

            if cap_id == PCI_CAP_ID_VNDR && cap_len >= 16 {
                let cfg_type = bus.pci_read_u8(ptr as u16 + 3)?;
                let bar = bus.pci_read_u8(ptr as u16 + 4)?;
                let id = bus.pci_read_u8(ptr as u16 + 5)?;
                let offset_lo = bus.pci_read_u32(ptr as u16 + 8)? as u64;
                let length_lo = bus.pci_read_u32(ptr as u16 + 12)? as u64;

                match VirtioPciCapType::from_u8(cfg_type) {
                    Some(VirtioPciCapType::CommonCfg) => {
                        caps.common_cfg = Some(VirtioBarRegion {
                            bar,
                            id,
                            offset: offset_lo,
                            length: length_lo,
                        });
                    }
                    Some(VirtioPciCapType::NotifyCfg) => {
                        caps.notify_cfg = Some(VirtioBarRegion {
                            bar,
                            id,
                            offset: offset_lo,
                            length: length_lo,
                        });
                        if cap_len >= 20 {
                            caps.notify_off_multiplier = bus.pci_read_u32(ptr as u16 + 16)?;
                        }
                    }
                    Some(VirtioPciCapType::IsrCfg) => {
                        caps.isr_cfg = Some(VirtioBarRegion {
                            bar,
                            id,
                            offset: offset_lo,
                            length: length_lo,
                        });
                    }
                    Some(VirtioPciCapType::DeviceCfg) => {
                        caps.device_cfg = Some(VirtioBarRegion {
                            bar,
                            id,
                            offset: offset_lo,
                            length: length_lo,
                        });
                    }
                    Some(VirtioPciCapType::SharedMemoryCfg) => {
                        let (offset, length) = if cap_len >= 24 {
                            let off_hi = bus.pci_read_u32(ptr as u16 + 16)? as u64;
                            let len_hi = bus.pci_read_u32(ptr as u16 + 20)? as u64;
                            (offset_lo | (off_hi << 32), length_lo | (len_hi << 32))
                        } else {
                            (offset_lo, length_lo)
                        };
                        if id == shm_id::HOST_VISIBLE {
                            caps.shm_host_visible = Some(VirtioBarRegion {
                                bar,
                                id,
                                offset,
                                length,
                            });
                        }
                    }
                    _ => {}
                }
            }
            ptr = next;
        }

        Ok(caps)
    }

    fn setup_virtqueue(
        bus: &mut B,
        common: VirtioBarRegion,
        queue_index: u16,
    ) -> Result<(SplitVirtqueue, DmaAllocation), DeviceError> {
        bus.bar_write_u16(
            common.bar,
            common.offset + common_cfg_offset::QUEUE_SELECT as u64,
            queue_index,
        )?;
        let max_size = bus.bar_read_u16(
            common.bar,
            common.offset + common_cfg_offset::QUEUE_SIZE as u64,
        )?;
        let max_q = MAX_VIRTQUEUE_SIZE as u16;
        let chosen_size = if max_size > max_q {
            max_q
        } else if max_size == 0 {
            return Err(DeviceError::Virtqueue(VirtqueueError::InvalidQueueSize));
        } else {
            max_size
        };

        bus.bar_write_u16(
            common.bar,
            common.offset + common_cfg_offset::QUEUE_SIZE as u64,
            chosen_size,
        )?;

        let notify_off = bus.bar_read_u16(
            common.bar,
            common.offset + common_cfg_offset::QUEUE_NOTIFY_OFF as u64,
        )?;

        let layout = SplitVirtqueueLayout::compute(chosen_size)
            .ok_or(DeviceError::Virtqueue(VirtqueueError::InvalidQueueSize))?;
        let dma = bus.alloc_dma(layout.total_size)?;
        let vq = match unsafe { SplitVirtqueue::init(queue_index, chosen_size, notify_off, dma.va, dma.pa) } {
            Ok(v) => v,
            Err(e) => {
                bus.free_dma(dma);
                return Err(DeviceError::Virtqueue(e));
            }
        };

        let write_u64 = |bus: &B, off_lo: usize, off_hi: usize, val: u64| -> Result<(), VirtioBusError> {
            bus.bar_write_u32(common.bar, common.offset + off_lo as u64, (val & 0xffff_ffff) as u32)?;
            bus.bar_write_u32(common.bar, common.offset + off_hi as u64, (val >> 32) as u32)?;
            Ok(())
        };

        let setup_res: Result<(), VirtioBusError> = (|| {
            write_u64(
                bus,
                common_cfg_offset::QUEUE_DESC_LO,
                common_cfg_offset::QUEUE_DESC_HI,
                vq.desc_pa(),
            )?;
            write_u64(
                bus,
                common_cfg_offset::QUEUE_DRIVER_LO,
                common_cfg_offset::QUEUE_DRIVER_HI,
                vq.avail_pa(),
            )?;
            write_u64(
                bus,
                common_cfg_offset::QUEUE_DEVICE_LO,
                common_cfg_offset::QUEUE_DEVICE_HI,
                vq.used_pa(),
            )?;
            bus.bar_write_u16(
                common.bar,
                common.offset + common_cfg_offset::QUEUE_ENABLE as u64,
                1,
            )?;
            Ok(())
        })();
        if let Err(e) = setup_res {
            bus.free_dma(dma);
            return Err(DeviceError::Bus(e));
        }

        Ok((vq, dma))
    }

    pub fn supports_virgl(&self) -> bool {
        (self.negotiated_features & features::VIRTIO_GPU_F_VIRGL) != 0
    }

    pub fn supports_edid(&self) -> bool {
        (self.negotiated_features & features::VIRTIO_GPU_F_EDID) != 0
    }

    pub fn supports_blob(&self) -> bool {
        (self.negotiated_features & features::VIRTIO_GPU_F_RESOURCE_BLOB) != 0
    }

    pub fn supports_context_init(&self) -> bool {
        (self.negotiated_features & features::VIRTIO_GPU_F_CONTEXT_INIT) != 0
    }

    pub fn supports_venus(&self) -> bool {
        self.capsets.iter().any(|c| c.capset_id == capset::VENUS)
    }

    /// Selects the best 3D VirGL capset advertised by the host (`VIRGL2` -> `VIRGL` -> first -> `0`).
    pub fn preferred_3d_capset(&self) -> u32 {
        if self.capsets.iter().any(|c| c.capset_id == capset::VIRGL2) {
            return capset::VIRGL2;
        }
        if self.capsets.iter().any(|c| c.capset_id == capset::VIRGL) {
            return capset::VIRGL;
        }
        if let Some(first) = self.capsets.first() {
            return first.capset_id;
        }
        0
    }

    pub fn shm_bar_size(&self) -> u64 {
        match self.caps.shm_host_visible {
            Some(r) => r.length,
            None => 0,
        }
    }

    pub fn active_scanout_resolution(&self) -> (u32, u32) {
        for s in &self.scanouts {
            if s.enabled && s.rect.width > 0 && s.rect.height > 0 {
                return (s.rect.width, s.rect.height);
            }
        }
        (1280, 720)
    }

    fn ring_doorbell(&self, queue_index: u16, notify_off: u16) -> Result<(), DeviceError> {
        let notify = self
            .caps
            .notify_cfg
            .ok_or(DeviceError::MissingCapability("NOTIFY_CFG"))?;
        let offset = notify.offset + (notify_off as u64) * (self.caps.notify_off_multiplier as u64);
        self.bus.bar_write_u16(notify.bar, offset, queue_index)?;
        Ok(())
    }

    /// Reads the VirtIO ISR status byte (read-to-clear) inside `DxgkDdiInterruptRoutine`.
    pub fn read_isr_status(&self) -> Result<u8, DeviceError> {
        let isr = self
            .caps
            .isr_cfg
            .ok_or(DeviceError::MissingCapability("ISR_CFG"))?;
        Ok(self.bus.bar_read_u8(isr.bar, isr.offset)?)
    }

    /// Monotonically advances `last_completed_wddm_fence` (32-bit wrap-safe) so out-of-order
    /// or post-reset completions never regress the reported WDDM fence backwards.
    #[inline]
    fn advance_wddm_fence(&mut self, wf: u32) {
        if wf == 0 {
            return;
        }
        let cur = self.last_completed_wddm_fence;
        if cur == 0 || (wf.wrapping_sub(cur) as i32) > 0 {
            self.last_completed_wddm_fence = wf;
        }
    }

    /// Returns `true` if there are still in-flight async commands queued in `controlq`.
    #[inline]
    pub fn has_in_flight(&self) -> bool {
        self.in_flight_count > 0
    }

    /// Returns `true` if any in-flight `controlq` entry currently carries a linked WDDM
    /// `SubmissionFenceId` (distinct from unlinked `DxgkDdiEscape` traffic).
    #[inline]
    pub fn has_in_flight_wddm_fence(&self) -> bool {
        self.wddm_in_flight_count > 0
    }

    /// Detaches all pending WDDM `SubmissionFenceId` links from in-flight `controlq` entries
    /// (called on `DxgkDdiPreemptCommand` and `DxgkDdiResetEngine`) so preempted or aborted
    /// WDDM fences are never signaled late after preemption/reset.
    pub fn clear_in_flight_wddm_fences(&mut self) {
        if self.wddm_in_flight_count == 0 {
            return;
        }
        for slot in self.in_flight_slots.iter_mut() {
            if let Some(sub) = slot.as_mut() {
                sub.wddm_submission_fence = None;
            }
        }
        self.wddm_in_flight_count = 0;
    }

    /// Maximum number of in-flight `controlq` commands allowed before applying backpressure.
    ///
    /// Reserves at least 25% of the virtqueue (4..=16 command slots, i.e., 8..=32 descriptors)
    /// so `DISPATCH_LEVEL` WDDM submissions (`DxgkDdiSubmitCommandVirtual`) and DPC scanout flips
    /// never hit `VirtqueueError::RingFull` under multi-process 4K RDP + DWM load.
    #[inline]
    pub fn max_in_flight_threshold(&self) -> usize {
        let max_cmds = (self.controlq.queue_size() as usize) / 2;
        let reserve = (max_cmds / 4).max(4).min(16);
        max_cmds.saturating_sub(reserve).max(4)
    }

    /// Drains completed `controlq` entries and returns `Some(wait_fence)` if the queue is at or
    /// above its backpressure threshold (or has fewer than 4 free descriptors), allowing
    /// `PASSIVE_LEVEL` KMD callers to sleep cooperatively on `fence_event` with `adapter.lock`
    /// released instead of spinning at `DISPATCH_LEVEL` or failing with `VirtqueueError::RingFull`.
    pub fn controlq_backpressure_fence(&mut self) -> Option<u64> {
        let _ = self.drain_completed_queues();
        if self.in_flight_count < self.max_in_flight_threshold() && self.controlq.num_free() >= 4 {
            return None;
        }
        let mut oldest = u64::MAX;
        for slot in self.in_flight_slots.iter() {
            if let Some(sub) = slot.as_ref() {
                if sub.virtio_fence_id != 0 && sub.virtio_fence_id < oldest {
                    oldest = sub.virtio_fence_id;
                }
            }
        }
        if oldest != u64::MAX {
            Some(oldest)
        } else {
            Some(self.last_completed_fence.saturating_add(1))
        }
    }

    fn alloc_cmd_dma(&mut self, min_size: usize) -> Result<DmaAllocation, VirtioBusError> {
        if min_size <= POOL_DMA_SMALL_SIZE {
            if let Some(dma) = self.free_dma_4k.pop() {
                return Ok(dma);
            }
            return self.bus.alloc_dma(POOL_DMA_SMALL_SIZE);
        }
        if min_size <= POOL_DMA_MEDIUM_SIZE {
            if let Some(dma) = self.free_dma_68k.pop() {
                return Ok(dma);
            }
            return self.bus.alloc_dma(POOL_DMA_MEDIUM_SIZE);
        }
        if min_size <= POOL_DMA_LARGE_SIZE {
            if let Some(dma) = self.free_dma_260k.pop() {
                return Ok(dma);
            }
            return self.bus.alloc_dma(POOL_DMA_LARGE_SIZE);
        }
        self.bus.alloc_dma(min_size)
    }

    fn recycle_cmd_dma(&mut self, dma: DmaAllocation) {
        if dma.size == POOL_DMA_SMALL_SIZE && self.free_dma_4k.len() < 64 {
            self.free_dma_4k.push(dma);
        } else if dma.size == POOL_DMA_MEDIUM_SIZE && self.free_dma_68k.len() < 16 {
            self.free_dma_68k.push(dma);
        } else if dma.size == POOL_DMA_LARGE_SIZE && self.free_dma_260k.len() < 4 {
            self.free_dma_260k.push(dma);
        } else {
            self.bus.free_dma(dma);
        }
    }

    /// Public helper allowing KMD `DxgkDdiEscape(Submit3d)` to acquire a pooled contiguous DMA
    /// buffer, populate the VirGL payload directly at `PASSIVE_LEVEL` (offset `SUBMIT_3D_HEADER_SIZE`)
    /// without holding the `DISPATCH_LEVEL` spinlock or copying through an intermediate pool buffer,
    /// and then submit it with `submit_3d_prepared`.
    pub fn alloc_submit_3d_dma(&mut self, payload_len: usize) -> Result<DmaAllocation, DeviceError> {
        let total_cmd = SUBMIT_3D_HEADER_SIZE.saturating_add(payload_len);
        let resp_offset = (total_cmd + 63) & !63;
        let combined_size = resp_offset.saturating_add(size_of::<VirtioGpuCtrlHdr>());
        Ok(self.alloc_cmd_dma(combined_size)?)
    }

    /// Returns a previously acquired `alloc_submit_3d_dma` buffer to the pool if submission was aborted.
    pub fn recycle_cmd_dma_public(&mut self, dma: DmaAllocation) {
        self.recycle_cmd_dma(dma);
    }

    /// Reclaims one completed `controlq` slot in O(1) without heap allocation.
    #[inline]
    fn reclaim_used_slot(
        &mut self,
        head_id: u16,
        token: u64,
        mut out: Option<&mut Vec<CompletedFence>>,
    ) {
        if self.sync_dma_in_flight_token == Some(token) {
            self.sync_dma_in_flight_token = None;
        }
        let slot_idx = head_id as usize;
        if slot_idx < self.in_flight_slots.len() {
            if let Some(sub) = self.in_flight_slots[slot_idx].take() {
                self.in_flight_count = self.in_flight_count.saturating_sub(1);
                if sub.virtio_fence_id > self.last_completed_fence {
                    self.last_completed_fence = sub.virtio_fence_id;
                }
                if let Some(wf) = sub.wddm_submission_fence {
                    self.wddm_in_flight_count = self.wddm_in_flight_count.saturating_sub(1);
                    self.advance_wddm_fence(wf);
                }
                if let Some(ref mut vec_out) = out {
                    if sub.virtio_fence_id != 0 {
                        vec_out.push(CompletedFence {
                            virtio_fence_id: sub.virtio_fence_id,
                            wddm_submission_fence: sub.wddm_submission_fence,
                        });
                    }
                }
                if let Some(dma) = sub.dma {
                    self.recycle_cmd_dma(dma);
                }
                if let Some(extra) = sub.extra_dma {
                    self.bus.free_dma(extra);
                }
                for backing_dma in sub.deferred_free_backing {
                    self.bus.free_dma(backing_dma);
                }
            }
        }
    }

    /// Zero-allocation drain of all completed entries from `controlq` and `cursorq`.
    /// Returns the number of completed `controlq` entries reclaimed.
    pub fn drain_completed_queues(&mut self) -> u32 {
        let mut count = 0u32;
        while let Some(used) = self.controlq.pop_used() {
            self.reclaim_used_slot(used.head_id, used.token, None);
            count += 1;
        }
        while self.cursorq.pop_used().is_some() {}
        count
    }

    /// Drains all completed entries from `controlq` and `cursorq` and returns their fence records.
    pub fn process_completed_queues(&mut self) -> Vec<CompletedFence> {
        let mut completed = Vec::new();
        while let Some(used) = self.controlq.pop_used() {
            self.reclaim_used_slot(used.head_id, used.token, Some(&mut completed));
        }
        while self.cursorq.pop_used().is_some() {}
        completed
    }

    /// Returns the most recently allocated VirtIO-GPU fence ID (0 if none submitted yet).
    pub fn last_submitted_fence(&self) -> u64 {
        self.next_fence_id.saturating_sub(1)
    }

    /// Attaches a WDDM `SubmissionFenceId` to an already in-flight VirtIO-GPU fence (submitted
    /// via `DxgkDdiEscape(Submit3d)`) so `DxgkDdiDpcRoutine` signals `DXGK_INTERRUPT_DMA_COMPLETED`
    /// only when the host VirGL GPU actually finishes executing that command stream.
    ///
    /// Returns `true` if the VirtIO fence is still in-flight on the host and was linked; returns
    /// `false` if the host has already completed it (caller should complete the WDDM fence via DPC).
    pub fn attach_wddm_fence_to_in_flight(
        &mut self,
        virtio_fence_id: u64,
        wddm_fence: u32,
    ) -> bool {
        let _ = self.drain_completed_queues();
        // Enforce strict FIFO completion ordering across concurrent processes: if a newer
        // in-flight VirtIO fence already carries an earlier WDDM submission fence, attach
        // `wddm_fence` to that newer VirtIO fence (or `virtio_fence_id`, whichever is newer)
        // so `wddm_fence` can never retire before an earlier WDDM submission finishes on host.
        let mut target_virtio = virtio_fence_id;
        if self.wddm_in_flight_count > 0 {
            for slot in self.in_flight_slots.iter() {
                if let Some(sub) = slot.as_ref() {
                    if sub.wddm_submission_fence.is_some() && sub.virtio_fence_id > target_virtio {
                        target_virtio = sub.virtio_fence_id;
                    }
                }
            }
        }
        if target_virtio == 0 || self.last_completed_fence >= target_virtio {
            return false;
        }
        // O(1) fast path: 99.9% of calls link to the most recently submitted descriptor.
        let hint = self.last_in_flight_head as usize;
        if hint < self.in_flight_slots.len() {
            if let Some(sub) = self.in_flight_slots[hint].as_mut() {
                if sub.virtio_fence_id == target_virtio {
                    let was_none = sub.wddm_submission_fence.is_none();
                    let should_update = match sub.wddm_submission_fence {
                        None => true,
                        Some(prev) => (wddm_fence.wrapping_sub(prev) as i32) > 0,
                    };
                    if should_update {
                        sub.wddm_submission_fence = Some(wddm_fence);
                        if was_none {
                            self.wddm_in_flight_count = self.wddm_in_flight_count.saturating_add(1);
                        }
                    }
                    return true;
                }
            }
        }
        for slot in self.in_flight_slots.iter_mut() {
            if let Some(sub) = slot.as_mut() {
                if sub.virtio_fence_id == target_virtio {
                    let was_none = sub.wddm_submission_fence.is_none();
                    let should_update = match sub.wddm_submission_fence {
                        None => true,
                        Some(prev) => (wddm_fence.wrapping_sub(prev) as i32) > 0,
                    };
                    if should_update {
                        sub.wddm_submission_fence = Some(wddm_fence);
                        if was_none {
                            self.wddm_in_flight_count = self.wddm_in_flight_count.saturating_add(1);
                        }
                    }
                    return true;
                }
            }
        }
        false
    }

    /// Executes a synchronous controlq command expecting only a `VirtioGpuCtrlHdr` OK response
    /// with zero heap allocation (`Vec`).
    fn send_control_sync_ok(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
    ) -> Result<(), DeviceError> {
        self.send_control_sync_inner(cmd_bytes, extra_bytes, size_of::<VirtioGpuCtrlHdr>(), false)
            .map(|_| ())
    }

    /// Synchronously executes a controlq command (optional trailing data) and copies response bytes.
    ///
    /// Reuses pre-allocated `sync_cmd_dma` / `sync_resp_dma` (16 KiB each) so normal commands
    /// perform zero dynamic `MmAllocateContiguousMemory` / `MmFreeContiguousMemory` calls at
    /// `DISPATCH_LEVEL`, and tracks any timed-out dynamic DMA buffers in `in_flight_slots` so they
    /// are reclaimed cleanly when the host completes or during `Drop` (zero UAF, zero leak).
    fn send_control_sync(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        resp_len: usize,
    ) -> Result<Vec<u8>, DeviceError> {
        self.send_control_sync_inner(cmd_bytes, extra_bytes, resp_len, true)
    }

    fn send_control_sync_inner(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        resp_len: usize,
        copy_response: bool,
    ) -> Result<Vec<u8>, DeviceError> {
        // Reclaim completed async descriptors and apply gentle backpressure if `controlq` is near full.
        let _ = self.drain_completed_queues();
        let threshold = self.max_in_flight_threshold();
        let mut spins = 0u32;
        while self.in_flight_count >= threshold && spins < 500 {
            self.bus.stall_us(10);
            let _ = self.drain_completed_queues();
            spins += 1;
        }

        let total_cmd = cmd_bytes.len() + extra_bytes.map_or(0, |b| b.len());
        let shared_sync_busy = self.sync_dma_in_flight_token.is_some();
        let cmd_alloc_needed = shared_sync_busy || total_cmd > self.sync_cmd_dma.size;
        let cmd_dma = if cmd_alloc_needed {
            self.bus.alloc_dma(total_cmd.max(64))?
        } else {
            self.sync_cmd_dma
        };
        unsafe {
            core::ptr::copy_nonoverlapping(cmd_bytes.as_ptr(), cmd_dma.va, cmd_bytes.len());
            if let Some(extra) = extra_bytes {
                core::ptr::copy_nonoverlapping(
                    extra.as_ptr(),
                    cmd_dma.va.add(cmd_bytes.len()),
                    extra.len(),
                );
            }
        }

        let resp_alloc_needed = shared_sync_busy || resp_len > self.sync_resp_dma.size;
        let resp_dma = if resp_alloc_needed {
            match self.bus.alloc_dma(resp_len) {
                Ok(d) => d,
                Err(e) => {
                    if cmd_alloc_needed {
                        self.bus.free_dma(cmd_dma);
                    }
                    return Err(DeviceError::Bus(e));
                }
            }
        } else {
            self.sync_resp_dma
        };
        unsafe {
            core::ptr::write_bytes(resp_dma.va, 0, resp_len);
        }

        let token_seq = self.next_fence_id;
        self.next_fence_id = self.next_fence_id.wrapping_add(1).max(1);
        let sync_token = 0xFFFF_0000_0000_0000u64 | (token_seq & 0x0000_FFFF_FFFF_FFFF);
        let head_id = match self.controlq.push_chain(
            &[SgEntry {
                phys_addr: cmd_dma.pa,
                len: total_cmd as u32,
            }],
            &[SgEntry {
                phys_addr: resp_dma.pa,
                len: resp_len as u32,
            }],
            sync_token,
        ) {
            Ok(id) => id,
            Err(e) => {
                if cmd_alloc_needed {
                    self.bus.free_dma(cmd_dma);
                }
                if resp_alloc_needed {
                    self.bus.free_dma(resp_dma);
                }
                return Err(DeviceError::Virtqueue(e));
            }
        };

        self.ring_doorbell(self.controlq.queue_index(), self.controlq.notify_off())?;

        // Bounded poll: allow up to 3000 ms during `PASSIVE_LEVEL` `StartDevice` initialization
        // (QEMU `virtio-gpu-gl` initializes `virglrenderer` lazily on the first controlq command),
        // and <= 200 ms during runtime so we never trip Windows DPC watchdog (0x133).
        let max_iters = if self.init_complete { 20_000 } else { 300_000 };
        let mut found = false;
        for _ in 0..max_iters {
            while let Some(used) = self.controlq.pop_used() {
                if used.token == sync_token {
                    found = true;
                    break;
                }
                self.reclaim_used_slot(used.head_id, used.token, None);
            }
            if found {
                break;
            }
            self.bus.stall_us(10);
        }

        if !found {
            // Do NOT free DMA buffers while still live in the virtqueue! Record any dynamic
            // allocations in `in_flight_slots[head_id]` so they are reclaimed automatically once
            // QEMU finishes the descriptor or when `Drop` resets the VirtIO device.
            if !cmd_alloc_needed || !resp_alloc_needed {
                self.sync_dma_in_flight_token = Some(sync_token);
            }
            if cmd_alloc_needed || resp_alloc_needed {
                let slot_idx = head_id as usize;
                if slot_idx < self.in_flight_slots.len() && self.in_flight_slots[slot_idx].is_none() {
                    self.in_flight_slots[slot_idx] = Some(InFlightSubmission {
                        virtio_fence_id: 0,
                        wddm_submission_fence: None,
                        dma: if cmd_alloc_needed { Some(cmd_dma) } else { None },
                        extra_dma: if resp_alloc_needed { Some(resp_dma) } else { None },
                        deferred_free_backing: Vec::new(),
                    });
                    self.in_flight_count += 1;
                }
            }
            return Err(DeviceError::CommandTimeout);
        }

        let hdr_check = if resp_len >= size_of::<VirtioGpuCtrlHdr>() {
            let hdr = unsafe { core::ptr::read_unaligned(resp_dma.va as *const VirtioGpuCtrlHdr) };
            match VirtioGpuCtrlType::from_u32(hdr.hdr_type) {
                Some(t) if t.is_ok_response() => Ok(()),
                _ => Err(DeviceError::DeviceRejectedCommand(hdr.hdr_type)),
            }
        } else {
            Ok(())
        };

        let out = if copy_response && hdr_check.is_ok() {
            let mut v = Vec::with_capacity(resp_len);
            unsafe {
                core::ptr::copy_nonoverlapping(resp_dma.va, v.as_mut_ptr(), resp_len);
                v.set_len(resp_len);
            }
            v
        } else {
            Vec::new()
        };

        if cmd_alloc_needed {
            self.bus.free_dma(cmd_dma);
        }
        if resp_alloc_needed {
            self.bus.free_dma(resp_dma);
        }

        hdr_check?;
        Ok(out)
    }

    /// Asynchronously submits a fenced controlq command and returns its VirtIO fence ID.
    fn send_control_async_fenced(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        wddm_submission_fence: Option<u32>,
    ) -> Result<u64, DeviceError> {
        self.send_control_async_fenced_inner(
            cmd_bytes,
            extra_bytes,
            wddm_submission_fence,
            Vec::new(),
            true,
        )
    }

    fn send_control_async_fenced_with_cleanup(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        wddm_submission_fence: Option<u32>,
        deferred_free_backing: Vec<DmaAllocation>,
    ) -> Result<u64, DeviceError> {
        self.send_control_async_fenced_inner(
            cmd_bytes,
            extra_bytes,
            wddm_submission_fence,
            deferred_free_backing,
            true,
        )
    }

    fn apply_controlq_backpressure(&mut self) {
        let _ = self.drain_completed_queues();
        // Keep `DISPATCH_LEVEL` spin-wait brief (<= 2 ms) and only when descriptors are nearly
        // exhausted; `PASSIVE_LEVEL` KMD callers wait cooperatively via `controlq_backpressure_fence`.
        let threshold = self.max_in_flight_threshold();
        let mut spins = 0u32;
        while (self.in_flight_count >= threshold || self.controlq.num_free() < 2) && spins < 200 {
            self.bus.stall_us(10);
            let _ = self.drain_completed_queues();
            spins += 1;
        }
    }

    fn send_control_async_fenced_inner(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        wddm_submission_fence: Option<u32>,
        deferred_free_backing: Vec<DmaAllocation>,
        kick_doorbell: bool,
    ) -> Result<u64, DeviceError> {
        self.apply_controlq_backpressure();

        let fence_id = self.next_fence_id;
        self.next_fence_id += 1;

        let total_cmd = cmd_bytes.len() + extra_bytes.map_or(0, |b| b.len());
        let resp_offset = (total_cmd + 63) & !63;
        let resp_len = size_of::<VirtioGpuCtrlHdr>();
        let combined_size = resp_offset + resp_len;
        let dma = self.alloc_cmd_dma(combined_size)?;

        unsafe {
            core::ptr::copy_nonoverlapping(cmd_bytes.as_ptr(), dma.va, cmd_bytes.len());
            if let Some(extra) = extra_bytes {
                core::ptr::copy_nonoverlapping(
                    extra.as_ptr(),
                    dma.va.add(cmd_bytes.len()),
                    extra.len(),
                );
            }
            core::ptr::write_bytes(dma.va.add(resp_offset), 0, resp_len);
            // Patch fence flag & fence_id into the VirtioGpuCtrlHdr at byte 0
            let hdr_ptr = dma.va as *mut VirtioGpuCtrlHdr;
            let mut hdr = core::ptr::read_unaligned(hdr_ptr);
            hdr.flags |= VIRTIO_GPU_FLAG_FENCE;
            hdr.fence_id = fence_id;
            core::ptr::write_unaligned(hdr_ptr, hdr);
        }

        let head_id = match self.controlq.push_chain(
            &[SgEntry {
                phys_addr: dma.pa,
                len: total_cmd as u32,
            }],
            &[SgEntry {
                phys_addr: dma.pa + resp_offset as u64,
                len: resp_len as u32,
            }],
            fence_id,
        ) {
            Ok(id) => id,
            Err(e) => {
                self.recycle_cmd_dma(dma);
                for b in deferred_free_backing {
                    self.bus.free_dma(b);
                }
                return Err(DeviceError::Virtqueue(e));
            }
        };

        let slot_idx = head_id as usize;
        if wddm_submission_fence.is_some() {
            self.wddm_in_flight_count = self.wddm_in_flight_count.saturating_add(1);
        }
        self.in_flight_slots[slot_idx] = Some(InFlightSubmission {
            virtio_fence_id: fence_id,
            wddm_submission_fence,
            dma: Some(dma),
            extra_dma: None,
            deferred_free_backing,
        });
        self.in_flight_count += 1;
        self.last_in_flight_head = head_id;

        if kick_doorbell {
            self.ring_doorbell(self.controlq.queue_index(), self.controlq.notify_off())?;
        }
        Ok(fence_id)
    }

    /// Submits a `VIRTIO_GPU_CMD_SUBMIT_3D` whose VirGL/Venus payload was ALREADY copied directly
    /// into `dma.va[SUBMIT_3D_HEADER_SIZE .. SUBMIT_3D_HEADER_SIZE + payload_len]`, eliminating
    /// an entire intermediate kernel buffer copy and reducing spinlock hold time.
    pub fn submit_3d_prepared(
        &mut self,
        ctx_id: u32,
        dma: DmaAllocation,
        payload_len: usize,
        ring_idx: u8,
        wddm_submission_fence: Option<u32>,
    ) -> Result<u64, DeviceError> {
        if !self.supports_virgl() {
            self.recycle_cmd_dma(dma);
            return Err(DeviceError::NotSupported);
        }
        let total_cmd = SUBMIT_3D_HEADER_SIZE.saturating_add(payload_len);
        let resp_offset = (total_cmd + 63) & !63;
        let resp_len = size_of::<VirtioGpuCtrlHdr>();
        if resp_offset.saturating_add(resp_len) > dma.size {
            self.recycle_cmd_dma(dma);
            return Err(DeviceError::InvalidParameter);
        }

        self.apply_controlq_backpressure();

        let fence_id = self.next_fence_id;
        self.next_fence_id += 1;

        let mut hdr = VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdSubmit3d, ctx_id);
        if ring_idx != 0 && self.supports_context_init() {
            hdr = hdr.with_ring_idx(ring_idx);
        }
        hdr.flags |= VIRTIO_GPU_FLAG_FENCE;
        hdr.fence_id = fence_id;
        let cmd = VirtioGpuCmdSubmit {
            hdr,
            size: payload_len as u32,
            padding: 0,
        };

        unsafe {
            core::ptr::write_unaligned(dma.va as *mut VirtioGpuCmdSubmit, cmd);
            core::ptr::write_bytes(dma.va.add(resp_offset), 0, resp_len);
        }

        let head_id = match self.controlq.push_chain(
            &[SgEntry {
                phys_addr: dma.pa,
                len: total_cmd as u32,
            }],
            &[SgEntry {
                phys_addr: dma.pa + resp_offset as u64,
                len: resp_len as u32,
            }],
            fence_id,
        ) {
            Ok(id) => id,
            Err(e) => {
                self.recycle_cmd_dma(dma);
                return Err(DeviceError::Virtqueue(e));
            }
        };

        let slot_idx = head_id as usize;
        if wddm_submission_fence.is_some() {
            self.wddm_in_flight_count = self.wddm_in_flight_count.saturating_add(1);
        }
        self.in_flight_slots[slot_idx] = Some(InFlightSubmission {
            virtio_fence_id: fence_id,
            wddm_submission_fence,
            dma: Some(dma),
            extra_dma: None,
            deferred_free_backing: Vec::new(),
        });
        self.in_flight_count += 1;
        self.last_in_flight_head = head_id;

        self.ring_doorbell(self.controlq.queue_index(), self.controlq.notify_off())?;
        Ok(fence_id)
    }

    /// Refreshes display scanout modes via `VIRTIO_GPU_CMD_GET_DISPLAY_INFO` without
    /// allocating `VirtioGpuRespDisplayInfo` (408 B) on the kernel stack.
    pub fn refresh_display_info(&mut self) -> Result<(), DeviceError> {
        let cmd = VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdGetDisplayInfo);
        let resp = self.send_control_sync(
            as_bytes(&cmd),
            None,
            size_of::<VirtioGpuRespDisplayInfo>(),
        )?;
        if resp.len() < size_of::<VirtioGpuRespDisplayInfo>() {
            return Err(DeviceError::InvalidParameter);
        }
        let count = (self.config.num_scanouts as usize).clamp(1, VIRTIO_GPU_MAX_SCANOUTS);
        self.scanouts.clear();
        let pmodes_offset = size_of::<VirtioGpuCtrlHdr>();
        for i in 0..count {
            let entry_off = pmodes_offset + i * size_of::<VirtioGpuDisplayOne>();
            let mode = unsafe {
                core::ptr::read_unaligned(resp.as_ptr().add(entry_off) as *const VirtioGpuDisplayOne)
            };
            self.scanouts.push(ScanoutState {
                scanout_id: i as u32,
                enabled: mode.enabled != 0,
                rect: mode.r,
                active_res_id: 0,
                edid: Vec::new(),
            });
        }
        Ok(())
    }

    /// Fetches EDID blobs for every scanout via `VIRTIO_GPU_CMD_GET_EDID` without
    /// copying the 1,056-byte `VirtioGpuRespEdid` struct onto the kernel stack.
    pub fn refresh_edids(&mut self) -> Result<(), DeviceError> {
        let count = self.scanouts.len();
        for idx in 0..count {
            let cmd = VirtioGpuGetEdid {
                hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdGetEdid),
                scanout: idx as u32,
                padding: 0,
            };
            if let Ok(resp) = self.send_control_sync(
                as_bytes(&cmd),
                None,
                size_of::<VirtioGpuRespEdid>(),
            ) {
                let hdr_sz = size_of::<VirtioGpuCtrlHdr>();
                if resp.len() >= hdr_sz + 8 {
                    let raw_size = u32::from_le_bytes([
                        resp[hdr_sz],
                        resp[hdr_sz + 1],
                        resp[hdr_sz + 2],
                        resp[hdr_sz + 3],
                    ]) as usize;
                    let edid_start = hdr_sz + 8;
                    let avail = resp.len().saturating_sub(edid_start).min(1024);
                    let sz = raw_size.min(avail);
                    self.scanouts[idx].edid = resp[edid_start..edid_start + sz].to_vec();
                }
            }
        }
        Ok(())
    }

    /// Queries all 3D capsets advertised by the host (`VirGL`, `VirGL2`, `Venus`, etc.).
    ///
    /// Clamps `num_capsets` and `capset_max_size` defensively and skips individual unsupported
    /// capsets so host quirks never fail device initialization.
    pub fn discover_capsets(&mut self) -> Result<(), DeviceError> {
        self.capsets.clear();
        let capset_count = self.config.num_capsets.min(16);
        for idx in 0..capset_count {
            let info_cmd = VirtioGpuGetCapsetInfo {
                hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdGetCapsetInfo),
                capset_index: idx,
                padding: 0,
            };
            let info_bytes = match self.send_control_sync(
                as_bytes(&info_cmd),
                None,
                size_of::<VirtioGpuRespCapsetInfo>(),
            ) {
                Ok(b) if b.len() >= size_of::<VirtioGpuRespCapsetInfo>() => b,
                _ => continue,
            };
            let info = unsafe {
                core::ptr::read_unaligned(info_bytes.as_ptr() as *const VirtioGpuRespCapsetInfo)
            };
            if info.capset_id == 0 {
                continue;
            }

            let clamped_size = (info.capset_max_size as usize).min(16 * 1024);
            let data = if clamped_size == 0 {
                Vec::new()
            } else {
                let resp_size = size_of::<VirtioGpuCtrlHdr>() + clamped_size;
                let get_cmd = VirtioGpuGetCapset {
                    hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdGetCapset),
                    capset_id: info.capset_id,
                    capset_version: info.capset_max_version,
                };
                let cap_resp = match self.send_control_sync(as_bytes(&get_cmd), None, resp_size) {
                    Ok(resp) => Ok(resp),
                    Err(_) if info.capset_max_version != 0 => {
                        let fallback_cmd = VirtioGpuGetCapset {
                            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdGetCapset),
                            capset_id: info.capset_id,
                            capset_version: 0,
                        };
                        self.send_control_sync(as_bytes(&fallback_cmd), None, resp_size)
                    }
                    Err(e) => Err(e),
                };
                match cap_resp {
                    Ok(resp) if resp.len() >= size_of::<VirtioGpuCtrlHdr>() => {
                        resp[size_of::<VirtioGpuCtrlHdr>()..].to_vec()
                    }
                    _ => Vec::new(),
                }
            };

            self.capsets.push(CapsetEntry {
                capset_id: info.capset_id,
                max_version: info.capset_max_version,
                max_size: clamped_size as u32,
                data,
            });
        }
        Ok(())
    }

    /// Creates a 3D rendering context (`VIRTIO_GPU_CMD_CTX_CREATE`).
    pub fn create_context(&mut self, capset_id: u32, name: &str) -> Result<u32, DeviceError> {
        if !self.supports_virgl() {
            return Err(DeviceError::NotSupported);
        }
        let ctx_id = self.next_ctx_id;
        self.next_ctx_id += 1;
        let effective_capset = if self.supports_context_init() {
            if capset_id == 0 {
                self.preferred_3d_capset()
            } else if !self.capsets.is_empty()
                && !self.capsets.iter().any(|c| c.capset_id == capset_id)
            {
                self.preferred_3d_capset()
            } else {
                capset_id
            }
        } else {
            0
        };
        let cmd = VirtioGpuCtxCreate::new(ctx_id, effective_capset, name);
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), None)?;
        }

        self.contexts.insert(
            ctx_id,
            GpuContext {
                ctx_id,
                capset_id: effective_capset,
                attached_resources: BTreeMap::new(),
            },
        );
        Ok(ctx_id)
    }

    /// Destroys a 3D rendering context (`VIRTIO_GPU_CMD_CTX_DESTROY`).
    pub fn destroy_context(&mut self, ctx_id: u32) -> Result<(), DeviceError> {
        let cmd = VirtioGpuCtxDestroy {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxDestroy, ctx_id),
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), None)?;
        }
        self.contexts.remove(&ctx_id);
        Ok(())
    }

    /// Creates a 2D scanout resource (`VIRTIO_GPU_CMD_RESOURCE_CREATE_2D`).
    pub fn create_resource_2d(
        &mut self,
        format: u32,
        width: u32,
        height: u32,
    ) -> Result<u32, DeviceError> {
        let res_id = self.next_res_id;
        self.next_res_id += 1;
        let cmd = VirtioGpuResourceCreate2d {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceCreate2d),
            resource_id: res_id,
            format,
            width,
            height,
        };
        self.send_control_sync_ok(as_bytes(&cmd), None)?;

        let byte_size = (width as u64) * (height as u64) * 4;
        self.resources.insert(
            res_id,
            GpuResource {
                res_id,
                target: 2,
                format,
                bind: 0,
                width,
                height,
                depth: 1,
                is_3d: false,
                is_blob: false,
                kmd_alloc_owned: false,
                byte_size,
                backing: Vec::new(),
                last_transfer_to_host_fence: 0,
                shm_offset: None,
                shm_mapped_size: 0,
                shm_cache_type: 0,
            },
        );
        Ok(res_id)
    }

    /// Creates a 3D VirGL resource (`VIRTIO_GPU_CMD_RESOURCE_CREATE_3D`) and optionally attaches it to `ctx_id`.
    pub fn create_resource_3d(
        &mut self,
        ctx_id: u32,
        target: u32,
        format: u32,
        bind: u32,
        width: u32,
        height: u32,
        depth: u32,
        array_size: u32,
        last_level: u32,
        nr_samples: u32,
        flags: u32,
    ) -> Result<u32, DeviceError> {
        if !self.supports_virgl() {
            return Err(DeviceError::NotSupported);
        }
        let res_id = self.next_res_id;
        self.next_res_id += 1;

        // Normalize Gallium/virglrenderer parameters:
        // - `VIRGL_FORMAT_Z24_UNORM_S8_UINT` (19) is absent from virglrenderer's `tex_conv_table`;
        //   map it to `VIRGL_FORMAT_S8_UINT_Z24_UNORM` (20) (`GL_DEPTH24_STENCIL8`).
        // - `PIPE_BUFFER` resources cannot carry mipmaps, array layers, or multisampling.
        // - Single-sampled resources MUST pass nr_samples = 0 (not 1) to virglrenderer.
        // - Non-zero default bind flags avoid VIRGL invalid-parameter rejections.
        let normalized_format = if format == virtio_gpu_proto::format::PipeFormat::Z24UnormS8Uint as u32 {
            virtio_gpu_proto::format::PipeFormat::S8UintZ24Unorm as u32
        } else {
            format
        };
        let (norm_height, norm_depth, norm_array_size, norm_last_level, normalized_samples) =
            if target == 0 {
                (1u32, 1u32, 1u32, 0u32, 0u32)
            } else {
                (
                    height.max(1),
                    depth.max(1),
                    array_size.max(1),
                    last_level,
                    if nr_samples <= 1 { 0 } else { nr_samples },
                )
            };
        let normalized_bind = if bind == 0 {
            if target == 0 {
                virtio_gpu_proto::format::PipeBindFlags::VERTEX_BUFFER
            } else {
                virtio_gpu_proto::format::PipeBindFlags::SAMPLER_VIEW
                    | virtio_gpu_proto::format::PipeBindFlags::RENDER_TARGET
            }
        } else {
            bind
        };

        let cmd = VirtioGpuResourceCreate3d {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceCreate3d),
            resource_id: res_id,
            target,
            format: normalized_format,
            bind: normalized_bind,
            width,
            height: norm_height,
            depth: norm_depth,
            array_size: norm_array_size,
            last_level: norm_last_level,
            nr_samples: normalized_samples,
            flags,
            padding: 0,
        };
        let async_create = self.init_complete && normalized_samples == 0;
        let batch_with_attach = async_create && ctx_id != 0;
        if async_create {
            // Defer doorbell kick when immediately followed by `ctx_attach_resource` so both
            // commands share a single PCI MMIO VMEXIT.
            let _ = self.send_control_async_fenced_inner(
                as_bytes(&cmd),
                None,
                None,
                Vec::new(),
                !batch_with_attach,
            )?;
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), None)?;
        }

        let byte_size = if target == 0 {
            width as u64
        } else if let Some(pf) = virtio_gpu_proto::format::PipeFormat::from_u32(normalized_format) {
            let bpp = pf.bytes_per_pixel().max(1) as u64;
            let slices = (norm_depth as u64).saturating_mul(norm_array_size as u64);
            if pf.is_block_compressed() {
                (width.div_ceil(4).max(1) as u64)
                    * (norm_height.div_ceil(4).max(1) as u64)
                    * slices
                    * bpp
            } else {
                (width as u64) * (norm_height as u64) * slices * bpp
            }
        } else {
            let slices = (norm_depth as u64).saturating_mul(norm_array_size as u64);
            (width as u64) * (norm_height as u64) * slices * 4
        };

        self.resources.insert(
            res_id,
            GpuResource {
                res_id,
                target,
                format: normalized_format,
                bind: normalized_bind,
                width,
                height: norm_height,
                depth: norm_depth,
                is_3d: true,
                is_blob: false,
                kmd_alloc_owned: false,
                byte_size,
                backing: Vec::new(),
                last_transfer_to_host_fence: 0,
                shm_offset: None,
                shm_mapped_size: 0,
                shm_cache_type: 0,
            },
        );

        if ctx_id != 0 {
            if let Err(e) = self.ctx_attach_resource(ctx_id, res_id) {
                if batch_with_attach {
                    let _ = self.ring_doorbell(self.controlq.queue_index(), self.controlq.notify_off());
                }
                return Err(e);
            }
        }

        Ok(res_id)
    }

    /// Allocates page-aligned DMA backing chunks using scatter-gather tiers
    /// (1 MiB -> 256 KiB -> 64 KiB -> 4 KiB) so large 4K/8K textures and guest blobs
    /// remain resilient to physical memory fragmentation while keeping SG entry counts low.
    fn alloc_backing_chunks(bus: &mut B, size: usize) -> Result<Vec<DmaAllocation>, DeviceError> {
        let total_aligned = (size.max(4096) + 4095) & !4095;
        let mut chunks: Vec<DmaAllocation> = Vec::new();
        if total_aligned <= 1024 * 1024 {
            if let Ok(single) = bus.alloc_dma(total_aligned) {
                chunks.push(single);
            }
        }
        if chunks.is_empty() {
            const CHUNK_TIERS: [usize; 4] = [1024 * 1024, 256 * 1024, 64 * 1024, 4096];
            let mut remaining = total_aligned;
            while remaining > 0 {
                let mut allocated = None;
                for &tier in &CHUNK_TIERS {
                    let want = remaining.min(tier);
                    if let Ok(dma) = bus.alloc_dma(want) {
                        allocated = Some(dma);
                        break;
                    }
                }
                match allocated {
                    Some(dma) => {
                        remaining = remaining.saturating_sub(dma.size);
                        chunks.push(dma);
                    }
                    None => {
                        for c in chunks {
                            bus.free_dma(c);
                        }
                        return Err(DeviceError::Bus(VirtioBusError::DmaAllocationFailed));
                    }
                }
            }
        }
        Ok(chunks)
    }

    /// Creates a zero-copy Blob resource (`VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB`) for Venus / modern VirGL.
    pub fn create_blob(
        &mut self,
        ctx_id: u32,
        blob_mem: u32,
        blob_flags: u32,
        blob_id: u64,
        size: u64,
    ) -> Result<u32, DeviceError> {
        if !self.supports_blob() {
            return Err(DeviceError::NotSupported);
        }
        let res_id = self.next_res_id;
        self.next_res_id += 1;

        let mut backing_vec = Vec::new();
        let mut single_entry = VirtioGpuMemEntry::default();
        let mut entries_bytes: Vec<u8> = Vec::new();
        let mut nr_entries = 0u32;

        if blob_mem == blob_mem::GUEST || blob_mem == blob_mem::HOST3D_GUEST {
            let chunks = Self::alloc_backing_chunks(&mut self.bus, size.max(4096) as usize)?;
            nr_entries = chunks.len() as u32;
            if chunks.len() == 1 {
                single_entry = VirtioGpuMemEntry {
                    addr: chunks[0].pa,
                    length: chunks[0].size as u32,
                    padding: 0,
                };
            } else {
                entries_bytes.reserve_exact(chunks.len() * size_of::<VirtioGpuMemEntry>());
                for dma in &chunks {
                    let entry = VirtioGpuMemEntry {
                        addr: dma.pa,
                        length: dma.size as u32,
                        padding: 0,
                    };
                    entries_bytes.extend_from_slice(as_bytes(&entry));
                }
            }
            backing_vec = chunks;
        }

        let cmd = VirtioGpuResourceCreateBlob {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdResourceCreateBlob, ctx_id),
            resource_id: res_id,
            blob_mem,
            blob_flags,
            nr_entries,
            blob_id,
            size,
        };

        let extra = if nr_entries == 0 {
            None
        } else if nr_entries == 1 {
            Some(as_bytes(&single_entry))
        } else {
            Some(entries_bytes.as_slice())
        };
        if let Err(e) = self.send_control_sync_ok(as_bytes(&cmd), extra) {
            for dma in backing_vec {
                self.bus.free_dma(dma);
            }
            return Err(e);
        }

        self.resources.insert(
            res_id,
            GpuResource {
                res_id,
                target: 0,
                format: 0,
                bind: 0,
                width: size as u32,
                height: 1,
                depth: 1,
                is_3d: true,
                is_blob: true,
                kmd_alloc_owned: false,
                byte_size: size,
                backing: backing_vec,
                last_transfer_to_host_fence: 0,
                shm_offset: None,
                shm_mapped_size: 0,
                shm_cache_type: 0,
            },
        );
        Ok(res_id)
    }

    /// Returns `Some(byte_size)` when `res_id` exists and does not yet have guest DMA backing
    /// attached, allowing `PASSIVE_LEVEL` KMD callers to allocate large backing chunks (e.g.
    /// 33.2 MiB 4K surfaces) outside the `DISPATCH_LEVEL` adapter spinlock.
    pub fn resource_backing_needed(&self, res_id: u32) -> Option<usize> {
        let res = self.resources.get(&res_id)?;
        if res.backing.is_empty() {
            Some(res.byte_size.max(4096) as usize)
        } else {
            None
        }
    }

    /// Attaches caller-allocated guest DMA backing chunks to `res_id`.
    ///
    /// Returns `Ok(unused_chunks)` (non-empty only if another thread concurrently attached backing
    /// first, so the caller can free `unused_chunks` after releasing `adapter.lock`), or
    /// `Err((err, chunks))` returning ownership of `chunks` for safe `PASSIVE_LEVEL` cleanup.
    pub fn attach_prebuilt_backing(
        &mut self,
        res_id: u32,
        chunks: Vec<DmaAllocation>,
    ) -> Result<Vec<DmaAllocation>, (DeviceError, Vec<DmaAllocation>)> {
        match self.resources.get(&res_id) {
            None => return Err((DeviceError::NotFound, chunks)),
            Some(res) if !res.backing.is_empty() => return Ok(chunks),
            Some(_) => {}
        }
        if chunks.is_empty() {
            return Err((DeviceError::InvalidParameter, chunks));
        }

        let cmd = VirtioGpuResourceAttachBacking {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceAttachBacking),
            resource_id: res_id,
            nr_entries: chunks.len() as u32,
        };

        let single_entry: VirtioGpuMemEntry;
        let mut entries_bytes: Vec<u8> = Vec::new();
        let extra_slice: &[u8] = if chunks.len() == 1 {
            single_entry = VirtioGpuMemEntry {
                addr: chunks[0].pa,
                length: chunks[0].size as u32,
                padding: 0,
            };
            as_bytes(&single_entry)
        } else {
            if entries_bytes
                .try_reserve_exact(chunks.len() * size_of::<VirtioGpuMemEntry>())
                .is_err()
            {
                return Err((DeviceError::Bus(VirtioBusError::DmaAllocationFailed), chunks));
            }
            for dma in &chunks {
                let entry = VirtioGpuMemEntry {
                    addr: dma.pa,
                    length: dma.size as u32,
                    padding: 0,
                };
                entries_bytes.extend_from_slice(as_bytes(&entry));
            }
            entries_bytes.as_slice()
        };

        let attach_res = if self.init_complete {
            self.send_control_async_fenced(as_bytes(&cmd), Some(extra_slice), None)
                .map(|_| ())
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), Some(extra_slice))
        };
        if let Err(e) = attach_res {
            return Err((e, chunks));
        }

        if let Some(res) = self.resources.get_mut(&res_id) {
            res.backing = chunks;
            Ok(Vec::new())
        } else {
            Err((DeviceError::NotFound, chunks))
        }
    }

    /// Ensures guest DMA backing pages are allocated and attached for `res_id` without cloning
    /// the backing `Vec` on the common already-attached hot path.
    pub fn ensure_backing_attached(&mut self, res_id: u32) -> Result<(), DeviceError> {
        let size = {
            let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
            if !res.backing.is_empty() {
                return Ok(());
            }
            res.byte_size.max(4096) as usize
        };

        let chunks = Self::alloc_backing_chunks(&mut self.bus, size)?;

        let cmd = VirtioGpuResourceAttachBacking {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceAttachBacking),
            resource_id: res_id,
            nr_entries: chunks.len() as u32,
        };

        let single_entry: VirtioGpuMemEntry;
        let mut entries_bytes: Vec<u8> = Vec::new();
        let extra_slice: &[u8] = if chunks.len() == 1 {
            single_entry = VirtioGpuMemEntry {
                addr: chunks[0].pa,
                length: chunks[0].size as u32,
                padding: 0,
            };
            as_bytes(&single_entry)
        } else {
            entries_bytes.reserve_exact(chunks.len() * size_of::<VirtioGpuMemEntry>());
            for dma in &chunks {
                let entry = VirtioGpuMemEntry {
                    addr: dma.pa,
                    length: dma.size as u32,
                    padding: 0,
                };
                entries_bytes.extend_from_slice(as_bytes(&entry));
            }
            entries_bytes.as_slice()
        };

        let attach_res = if self.init_complete {
            self.send_control_async_fenced(as_bytes(&cmd), Some(extra_slice), None)
                .map(|_| ())
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), Some(extra_slice))
        };
        if let Err(e) = attach_res {
            for c in chunks {
                self.bus.free_dma(c);
            }
            return Err(e);
        }

        if let Some(res) = self.resources.get_mut(&res_id) {
            res.backing = chunks;
        } else {
            for c in chunks {
                self.bus.free_dma(c);
            }
            return Err(DeviceError::NotFound);
        }
        Ok(())
    }

    /// Allocates DMA backing pages (using scatter-gather 1 MiB / 256 KiB chunks for large 4K/8K resources
    /// so contiguous physical allocation never fails on fragmented VMs) and attaches them via
    /// `VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING`.
    pub fn ensure_backing(&mut self, res_id: u32) -> Result<Vec<DmaAllocation>, DeviceError> {
        self.ensure_backing_attached(res_id)?;
        let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
        Ok(res.backing.clone())
    }

    /// Attaches a resource to a 3D context (`VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE`).
    /// Refcounted per `(ctx_id, res_id)` so repeated attaches of a shared resource on the same
    /// context do not issue redundant host commands and require matching detaches.
    pub fn ctx_attach_resource(&mut self, ctx_id: u32, res_id: u32) -> Result<(), DeviceError> {
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            if let Some(rc) = ctx.attached_resources.get_mut(&res_id) {
                *rc = rc.saturating_add(1);
                return Ok(());
            }
        }
        let cmd = VirtioGpuCtxResource {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxAttachResource, ctx_id),
            resource_id: res_id,
            padding: 0,
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), None)?;
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.attached_resources.insert(res_id, 1);
        }
        Ok(())
    }

    /// Detaches a resource from a 3D context (`VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE`).
    /// Only sends `CTX_DETACH_RESOURCE` to the host once the per-context attachment refcount
    /// drops to zero.
    pub fn ctx_detach_resource(&mut self, ctx_id: u32, res_id: u32) -> Result<(), DeviceError> {
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            match ctx.attached_resources.get_mut(&res_id) {
                Some(rc) if *rc > 1 => {
                    *rc -= 1;
                    return Ok(());
                }
                Some(_) => {
                    ctx.attached_resources.remove(&res_id);
                }
                None => {
                    return Ok(());
                }
            }
        }
        let cmd = VirtioGpuCtxResource {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxDetachResource, ctx_id),
            resource_id: res_id,
            padding: 0,
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync_ok(as_bytes(&cmd), None)?;
        }
        Ok(())
    }

    /// Destroys a resource and frees its DMA backing (`VIRTIO_GPU_CMD_RESOURCE_UNREF`).
    pub fn destroy_resource(&mut self, res_id: u32) -> Result<(), DeviceError> {
        if let Some(res) = self.resources.get(&res_id) {
            if res.shm_offset.is_some() {
                let _ = self.unmap_blob(res_id);
            }
        }
        // Scrub destroyed resource from all contexts so `attached_resources` never leaks entries.
        for ctx in self.contexts.values_mut() {
            ctx.attached_resources.remove(&res_id);
        }
        let Some(removed) = self.resources.remove(&res_id) else {
            // Avoid sending a duplicate `RESOURCE_UNREF` (which QEMU rejects with `INVALID_RESOURCE_ID`).
            return Ok(());
        };
        let backing = removed.backing;
        let cmd = VirtioGpuResourceUnref {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceUnref),
            resource_id: res_id,
            padding: 0,
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced_with_cleanup(
                as_bytes(&cmd),
                None,
                None,
                backing,
            )?;
        } else {
            let res = self.send_control_sync_ok(as_bytes(&cmd), None);
            for dma in backing {
                self.bus.free_dma(dma);
            }
            res?;
        }
        Ok(())
    }

    /// Returns the in-flight VirtIO fence ID of an incomplete `TRANSFER_TO_HOST_3D` that is still
    /// reading `res_id`'s guest DMA backing, or `0` if `res_id`'s backing is safe to overwrite.
    pub fn pending_transfer_to_host_fence(&mut self, res_id: u32) -> u64 {
        let _ = self.drain_completed_queues();
        match self.resources.get(&res_id) {
            Some(res) if res.last_transfer_to_host_fence > self.last_completed_fence => {
                res.last_transfer_to_host_fence
            }
            _ => 0,
        }
    }

    /// Uploads guest data into a 3D resource (`VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D`).
    pub fn transfer_to_host_3d(
        &mut self,
        ctx_id: u32,
        res_id: u32,
        box3d: VirtioGpuBox,
        offset: u64,
        level: u32,
        stride: u32,
        layer_stride: u32,
        inline_data: Option<&[u8]>,
    ) -> Result<u64, DeviceError> {
        self.ensure_backing_attached(res_id)?;
        if let Some(src) = inline_data {
            let pending = self.pending_transfer_to_host_fence(res_id);
            if pending != 0 {
                let _ = self.wait_fence(pending, 25_000);
            }
            let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
            write_backing_bytes(&res.backing, offset as usize, src)?;
        }

        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferToHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        let fence_id = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        if let Some(res) = self.resources.get_mut(&res_id) {
            res.last_transfer_to_host_fence = fence_id;
        }
        Ok(fence_id)
    }

    /// Submits an asynchronous fenced `VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D` command so the
    /// KMD can release its `DISPATCH_LEVEL` spinlock and wait cooperatively at `PASSIVE_LEVEL`
    /// while the host performs `glReadPixels`, then copy bytes via `read_resource_backing`.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_transfer_from_host_3d_async(
        &mut self,
        ctx_id: u32,
        res_id: u32,
        box3d: VirtioGpuBox,
        offset: u64,
        level: u32,
        stride: u32,
        layer_stride: u32,
    ) -> Result<u64, DeviceError> {
        self.ensure_backing_attached(res_id)?;
        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferFromHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        self.send_control_async_fenced(as_bytes(&cmd), None, None)
    }

    /// Writes bytes into a resource's guest DMA backing (allocating & attaching backing if needed)
    /// so the KMD can stream large `TransferToHost3d` payloads in cache-friendly stripes without
    /// allocating a multi-megabyte temporary NonPagedPool buffer.
    pub fn write_resource_backing(
        &mut self,
        res_id: u32,
        offset: usize,
        src: &[u8],
    ) -> Result<(), DeviceError> {
        self.ensure_backing_attached(res_id)?;
        let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
        write_backing_bytes(&res.backing, offset, src)
    }

    /// Enqueues an asynchronous fenced `VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D` command assuming
    /// guest DMA backing has already been populated via `write_resource_backing`.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_transfer_to_host_3d_only(
        &mut self,
        ctx_id: u32,
        res_id: u32,
        box3d: VirtioGpuBox,
        offset: u64,
        level: u32,
        stride: u32,
        layer_stride: u32,
    ) -> Result<u64, DeviceError> {
        self.ensure_backing_attached(res_id)?;
        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferToHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        let fence_id = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        if let Some(res) = self.resources.get_mut(&res_id) {
            res.last_transfer_to_host_fence = fence_id;
        }
        Ok(fence_id)
    }

    /// Reads bytes from a resource's guest DMA backing after `submit_transfer_from_host_3d_async`
    /// has completed its VirtIO fence.
    pub fn read_resource_backing(
        &self,
        res_id: u32,
        offset: usize,
        out_buf: &mut [u8],
    ) -> Result<(), DeviceError> {
        let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
        read_backing_bytes(&res.backing, offset, out_buf)
    }

    /// Downloads host 3D resource contents back to guest memory (`VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D`).
    pub fn transfer_from_host_3d(
        &mut self,
        ctx_id: u32,
        res_id: u32,
        box3d: VirtioGpuBox,
        offset: u64,
        level: u32,
        stride: u32,
        layer_stride: u32,
        out_buf: Option<&mut [u8]>,
    ) -> Result<(), DeviceError> {
        self.ensure_backing_attached(res_id)?;
        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferFromHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        self.send_control_sync_ok(as_bytes(&cmd), None)?;

        if let Some(dst) = out_buf {
            let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
            read_backing_bytes(&res.backing, offset as usize, dst)?;
        }
        Ok(())
    }

    /// Submits a VirGL or Venus 3D command stream (`VIRTIO_GPU_CMD_SUBMIT_3D`).
    pub fn submit_3d(
        &mut self,
        ctx_id: u32,
        cmd_stream: &[u8],
        ring_idx: u8,
        wddm_submission_fence: Option<u32>,
    ) -> Result<u64, DeviceError> {
        if !self.supports_virgl() {
            return Err(DeviceError::NotSupported);
        }
        let mut hdr = VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdSubmit3d, ctx_id);
        if ring_idx != 0 && self.supports_context_init() {
            hdr = hdr.with_ring_idx(ring_idx);
        }
        let cmd = VirtioGpuCmdSubmit {
            hdr,
            size: cmd_stream.len() as u32,
            padding: 0,
        };
        self.send_control_async_fenced(as_bytes(&cmd), Some(cmd_stream), wddm_submission_fence)
    }

    /// Allocates an aligned range in the host-visible SHM BAR, reusing freed ranges first
    /// so repeated `map_blob` / `unmap_blob` cycles never exhaust SHM space.
    fn alloc_shm_range(&mut self, aligned_size: u64, align: u64, shm_len: u64) -> Option<u64> {
        for idx in 0..self.shm_free_ranges.len() {
            let (start, len) = self.shm_free_ranges[idx];
            let aligned_start = (start + (align - 1)) & !(align - 1);
            let pad = aligned_start.saturating_sub(start);
            if len >= pad.saturating_add(aligned_size) {
                let end = start + len;
                let alloc_end = aligned_start + aligned_size;
                self.shm_free_ranges.remove(idx);
                if pad > 0 {
                    self.shm_free_ranges.insert(idx, (start, pad));
                }
                if alloc_end < end {
                    let insert_at = if pad > 0 { idx + 1 } else { idx };
                    self.shm_free_ranges.insert(insert_at, (alloc_end, end - alloc_end));
                }
                return Some(aligned_start);
            }
        }
        let aligned_offset = (self.shm_cursor + (align - 1)) & !(align - 1);
        if aligned_offset.saturating_add(aligned_size) > shm_len {
            return None;
        }
        if aligned_offset > self.shm_cursor {
            self.free_shm_range(self.shm_cursor, aligned_offset - self.shm_cursor);
        }
        self.shm_cursor = aligned_offset + aligned_size;
        Some(aligned_offset)
    }

    /// Returns a freed SHM range to the coalescing free-list and rewinds `shm_cursor` when possible.
    fn free_shm_range(&mut self, offset: u64, size: u64) {
        if size == 0 {
            return;
        }
        let pos = self
            .shm_free_ranges
            .partition_point(|&(start, _)| start < offset);
        self.shm_free_ranges.insert(pos, (offset, size));

        // Coalesce with next range if contiguous.
        if pos + 1 < self.shm_free_ranges.len() {
            let (cur_s, cur_l) = self.shm_free_ranges[pos];
            let (nxt_s, nxt_l) = self.shm_free_ranges[pos + 1];
            if cur_s.saturating_add(cur_l) == nxt_s {
                self.shm_free_ranges[pos] = (cur_s, cur_l.saturating_add(nxt_l));
                self.shm_free_ranges.remove(pos + 1);
            }
        }
        // Coalesce with previous range if contiguous.
        if pos > 0 {
            let (prv_s, prv_l) = self.shm_free_ranges[pos - 1];
            let (cur_s, cur_l) = self.shm_free_ranges[pos];
            if prv_s.saturating_add(prv_l) == cur_s {
                self.shm_free_ranges[pos - 1] = (prv_s, prv_l.saturating_add(cur_l));
                self.shm_free_ranges.remove(pos);
            }
        }
        // Rewind `shm_cursor` if the trailing free block reaches the cursor.
        while let Some(&(last_s, last_l)) = self.shm_free_ranges.last() {
            if last_s.saturating_add(last_l) == self.shm_cursor {
                self.shm_cursor = last_s;
                self.shm_free_ranges.pop();
            } else {
                break;
            }
        }
    }

    /// Maps a host-visible blob into the VirtIO-GPU SHM BAR (`VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB`).
    pub fn map_blob(&mut self, res_id: u32) -> Result<(u64, u32), DeviceError> {
        let shm = self
            .caps
            .shm_host_visible
            .ok_or(DeviceError::NotSupported)?;
        let (res_size, existing) = {
            let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
            if !res.is_blob {
                return Err(DeviceError::InvalidParameter);
            }
            (res.byte_size, res.shm_offset.map(|o| (o, res.shm_cache_type)))
        };
        if let Some(already_mapped) = existing {
            return Ok(already_mapped);
        }
        let align = (self.config.blob_alignment.max(4096) as u64).next_power_of_two();
        let aligned_size = (res_size.max(1) + (align - 1)) & !(align - 1);
        let aligned_offset = self
            .alloc_shm_range(aligned_size, align, shm.length)
            .ok_or(DeviceError::OutOfShmSpace)?;

        let cmd = VirtioGpuResourceMapBlob {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceMapBlob),
            resource_id: res_id,
            padding: 0,
            offset: aligned_offset,
        };
        let resp = match self.send_control_sync(
            as_bytes(&cmd),
            None,
            size_of::<VirtioGpuRespMapInfo>(),
        ) {
            Ok(r) => r,
            Err(e) => {
                self.free_shm_range(aligned_offset, aligned_size);
                return Err(e);
            }
        };
        let map_info = unsafe { core::ptr::read_unaligned(resp.as_ptr() as *const VirtioGpuRespMapInfo) };
        let cache = map_info.map_info & map_cache::MASK;

        if let Some(res) = self.resources.get_mut(&res_id) {
            res.shm_offset = Some(aligned_offset);
            res.shm_mapped_size = aligned_size;
            res.shm_cache_type = cache;
        }
        Ok((aligned_offset, cache))
    }

    /// Unmaps a previously mapped host-visible blob (`VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB`)
    /// and returns its SHM BAR interval to the coalescing free-list.
    pub fn unmap_blob(&mut self, res_id: u32) -> Result<(), DeviceError> {
        let is_mapped = self
            .resources
            .get(&res_id)
            .ok_or(DeviceError::NotFound)?
            .shm_offset
            .is_some();
        if !is_mapped {
            return Ok(());
        }
        let cmd = VirtioGpuResourceUnmapBlob {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceUnmapBlob),
            resource_id: res_id,
            padding: 0,
        };
        self.send_control_sync_ok(as_bytes(&cmd), None)?;
        let freed = if let Some(res) = self.resources.get_mut(&res_id) {
            let off = res.shm_offset.take();
            let sz = res.shm_mapped_size;
            res.shm_mapped_size = 0;
            off.map(|o| (o, sz))
        } else {
            None
        };
        if let Some((off, sz)) = freed {
            self.free_shm_range(off, sz);
        }
        Ok(())
    }

    /// Binds a resource to a display scanout (`VIRTIO_GPU_CMD_SET_SCANOUT`).
    pub fn set_scanout(
        &mut self,
        scanout_id: u32,
        res_id: u32,
        rect: VirtioGpuRect,
    ) -> Result<(), DeviceError> {
        let cmd = VirtioGpuSetScanout {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdSetScanout),
            r: rect,
            scanout_id,
            resource_id: res_id,
        };
        self.send_control_sync_ok(as_bytes(&cmd), None)?;
        if let Some(s) = self.scanouts.get_mut(scanout_id as usize) {
            s.active_res_id = res_id;
            s.rect = rect;
            s.enabled = res_id != 0;
        }
        Ok(())
    }

    /// Asynchronously binds a resource to a display scanout (`VIRTIO_GPU_CMD_SET_SCANOUT`)
    /// without spinning, safe for DPC execution.
    pub fn set_scanout_async(
        &mut self,
        scanout_id: u32,
        res_id: u32,
        rect: VirtioGpuRect,
    ) -> Result<u64, DeviceError> {
        if res_id != 0 && !self.resources.contains_key(&res_id) {
            return Err(DeviceError::NotFound);
        }
        let cmd = VirtioGpuSetScanout {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdSetScanout),
            r: rect,
            scanout_id,
            resource_id: res_id,
        };
        let fence = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        if let Some(s) = self.scanouts.get_mut(scanout_id as usize) {
            s.active_res_id = res_id;
            s.rect = rect;
            s.enabled = res_id != 0;
        }
        Ok(fence)
    }

    /// Batches `VIRTIO_GPU_CMD_SET_SCANOUT` and `VIRTIO_GPU_CMD_RESOURCE_FLUSH` into a single
    /// doorbell VMEXIT for DPC scanout flips.
    pub fn set_scanout_and_flush_async(
        &mut self,
        scanout_id: u32,
        res_id: u32,
        rect: VirtioGpuRect,
    ) -> Result<u64, DeviceError> {
        if res_id != 0 && !self.resources.contains_key(&res_id) {
            return Err(DeviceError::NotFound);
        }
        let do_flush = res_id != 0 && rect.width > 0 && rect.height > 0;
        let scanout_cmd = VirtioGpuSetScanout {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdSetScanout),
            r: rect,
            scanout_id,
            resource_id: res_id,
        };
        let fence = self.send_control_async_fenced_inner(
            as_bytes(&scanout_cmd),
            None,
            None,
            Vec::new(),
            !do_flush,
        )?;
        if let Some(s) = self.scanouts.get_mut(scanout_id as usize) {
            s.active_res_id = res_id;
            s.rect = rect;
            s.enabled = res_id != 0;
        }
        if do_flush {
            let flush_cmd = VirtioGpuResourceFlush {
                hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceFlush),
                r: rect,
                resource_id: res_id,
                padding: 0,
            };
            match self.send_control_async_fenced_inner(
                as_bytes(&flush_cmd),
                None,
                None,
                Vec::new(),
                true,
            ) {
                Ok(f) => return Ok(f),
                Err(e) => {
                    let _ = self.ring_doorbell(self.controlq.queue_index(), self.controlq.notify_off());
                    return Err(e);
                }
            }
        }
        Ok(fence)
    }

    /// Flushes a dirty rectangle of a scanout resource to the host display (`VIRTIO_GPU_CMD_RESOURCE_FLUSH`).
    pub fn resource_flush(&mut self, res_id: u32, rect: VirtioGpuRect) -> Result<u64, DeviceError> {
        let cmd = VirtioGpuResourceFlush {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceFlush),
            r: rect,
            resource_id: res_id,
            padding: 0,
        };
        self.send_control_async_fenced(as_bytes(&cmd), None, None)
    }

    /// Updates or moves the hardware cursor via the dedicated `cursorq` using the pre-allocated DMA buffer.
    pub fn move_or_update_cursor(
        &mut self,
        update_shape: bool,
        scanout_id: u32,
        res_id: u32,
        x: u32,
        y: u32,
        hot_x: u32,
        hot_y: u32,
    ) -> Result<(), DeviceError> {
        let cmd_type = if update_shape {
            VirtioGpuCtrlType::CmdUpdateCursor
        } else {
            VirtioGpuCtrlType::CmdMoveCursor
        };
        let cmd = VirtioGpuUpdateCursor {
            hdr: VirtioGpuCtrlHdr::new(cmd_type),
            pos: VirtioGpuCursorPos {
                scanout_id,
                x,
                y,
                padding: 0,
            },
            resource_id: res_id,
            hot_x,
            hot_y,
            padding: 0,
        };

        while self.cursorq.pop_used().is_some() {}

        // Use a 64-slot ring inside the existing 4 KiB `cursor_cmd_dma` page (`56 B` per command
        // aligned to `64 B`) so cursor moves/clicks are pushed asynchronously with ZERO
        // `DISPATCH_LEVEL` spin-wait (`stall_us`).
        const CURSOR_SLOT_STRIDE: usize = 64;
        const CURSOR_RING_SLOTS: usize = 64;
        let slot_idx = (self.cursor_ring_slot as usize) % CURSOR_RING_SLOTS;
        let slot_off = slot_idx * CURSOR_SLOT_STRIDE;
        let dma = self.cursor_cmd_dma;
        let (cmd_va, cmd_pa) = if slot_off + size_of::<VirtioGpuUpdateCursor>() <= dma.size {
            self.cursor_ring_slot = ((slot_idx + 1) % CURSOR_RING_SLOTS) as u8;
            (unsafe { dma.va.add(slot_off) }, dma.pa + slot_off as u64)
        } else {
            (dma.va, dma.pa)
        };
        unsafe {
            core::ptr::copy_nonoverlapping(
                as_bytes(&cmd).as_ptr(),
                cmd_va,
                size_of::<VirtioGpuUpdateCursor>(),
            );
        }
        let push_res = self.cursorq.push_chain(
            &[SgEntry {
                phys_addr: cmd_pa,
                len: size_of::<VirtioGpuUpdateCursor>() as u32,
            }],
            &[],
            0,
        );
        if push_res.is_ok() {
            let _ = self.ring_doorbell(self.cursorq.queue_index(), self.cursorq.notify_off());
        }
        push_res?;
        Ok(())
    }

    /// Polls until `target_fence` is completed or `max_iters` expires.
    pub fn wait_fence(&mut self, target_fence: u64, max_iters: u32) -> bool {
        if self.last_completed_fence >= target_fence {
            return true;
        }
        for _ in 0..max_iters {
            let _ = self.drain_completed_queues();
            if self.last_completed_fence >= target_fence {
                return true;
            }
            self.bus.stall_us(20);
        }
        false
    }

    /// Executes a WDDM DMA command buffer containing `ViogpuDmaPacketHeader` packets.
    pub fn execute_dma_buffer(
        &mut self,
        default_ctx_id: u32,
        dma_bytes: &[u8],
        wddm_submission_fence: u32,
    ) -> Result<Option<u64>, DeviceError> {
        let mut cursor = 0usize;
        let mut last_fence: Option<u64> = None;

        while cursor + size_of::<ViogpuDmaPacketHeader>() <= dma_bytes.len() {
            let pkt = unsafe {
                core::ptr::read_unaligned(
                    dma_bytes.as_ptr().add(cursor) as *const ViogpuDmaPacketHeader
                )
            };
            cursor += size_of::<ViogpuDmaPacketHeader>();

            if pkt.magic != VIOGPU_ABI_MAGIC {
                break;
            }

            let payload_len = pkt.payload_bytes as usize;
            if cursor + payload_len > dma_bytes.len() {
                return Err(DeviceError::InvalidParameter);
            }
            let payload = &dma_bytes[cursor..cursor + payload_len];
            cursor += (payload_len + 7) & !7; // 8-byte aligned packets

            let ctx_id = if pkt.ctx_id != 0 {
                pkt.ctx_id
            } else {
                default_ctx_id
            };

            match ViogpuDmaOpcode::from_u32(pkt.opcode) {
                Some(ViogpuDmaOpcode::Nop) => {}
                Some(ViogpuDmaOpcode::SubmitVirgl3d) => {
                    let f = self.submit_3d(ctx_id, payload, 0, Some(wddm_submission_fence))?;
                    last_fence = Some(f);
                }
                Some(ViogpuDmaOpcode::PresentFlush) => {
                    let (w, h) = self.active_scanout_resolution();
                    let rect = VirtioGpuRect {
                        x: 0,
                        y: 0,
                        width: w,
                        height: h,
                    };
                    let f = self.resource_flush(pkt.res_id, rect)?;
                    last_fence = Some(f);
                }
                _ => {}
            }
        }

        Ok(last_fence)
    }
}

impl<B: VirtioHardwareBus> Drop for VirtioGpuDevice<B> {
    fn drop(&mut self) {
        // Always reset the VirtIO PCI device and wait for `device_status == 0` BEFORE freeing
        // virtqueue / DMA memory so QEMU stops accessing guest physical addresses cleanly.
        if let Some(common) = self.caps.common_cfg {
            Self::reset_device(&self.bus, common);
        }

        for slot in self.in_flight_slots.iter_mut() {
            if let Some(sub) = slot.take() {
                if let Some(dma) = sub.dma {
                    self.bus.free_dma(dma);
                }
                if let Some(extra) = sub.extra_dma {
                    self.bus.free_dma(extra);
                }
                for backing_dma in sub.deferred_free_backing {
                    self.bus.free_dma(backing_dma);
                }
            }
        }
        self.in_flight_count = 0;
        self.wddm_in_flight_count = 0;
        while let Some(dma) = self.free_dma_4k.pop() {
            self.bus.free_dma(dma);
        }
        while let Some(dma) = self.free_dma_68k.pop() {
            self.bus.free_dma(dma);
        }
        while let Some(dma) = self.free_dma_260k.pop() {
            self.bus.free_dma(dma);
        }
        let res_keys: Vec<u32> = self.resources.keys().copied().collect();
        for id in res_keys {
            if let Some(res) = self.resources.remove(&id) {
                for dma in res.backing {
                    self.bus.free_dma(dma);
                }
            }
        }
        self.bus.free_dma(self.sync_cmd_dma);
        self.bus.free_dma(self.sync_resp_dma);
        self.bus.free_dma(self.cursor_cmd_dma);
        self.bus.free_dma(self.controlq_dma);
        self.bus.free_dma(self.cursorq_dma);
    }
}

fn backing_total_bytes(chunks: &[DmaAllocation]) -> usize {
    chunks.iter().fold(0usize, |acc, c| acc.saturating_add(c.size))
}

fn write_backing_bytes(
    chunks: &[DmaAllocation],
    offset: usize,
    src: &[u8],
) -> Result<(), DeviceError> {
    if offset.saturating_add(src.len()) > backing_total_bytes(chunks) {
        return Err(DeviceError::InvalidParameter);
    }
    let mut skip = offset;
    let mut src_pos = 0usize;
    for dma in chunks {
        if src_pos >= src.len() {
            break;
        }
        if skip >= dma.size {
            skip -= dma.size;
            continue;
        }
        let avail = dma.size - skip;
        let to_copy = avail.min(src.len() - src_pos);
        unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr().add(src_pos), dma.va.add(skip), to_copy);
        }
        skip = 0;
        src_pos += to_copy;
    }
    Ok(())
}

fn read_backing_bytes(
    chunks: &[DmaAllocation],
    offset: usize,
    dst: &mut [u8],
) -> Result<(), DeviceError> {
    if offset.saturating_add(dst.len()) > backing_total_bytes(chunks) {
        return Err(DeviceError::InvalidParameter);
    }
    let mut skip = offset;
    let mut dst_pos = 0usize;
    for dma in chunks {
        if dst_pos >= dst.len() {
            break;
        }
        if skip >= dma.size {
            skip -= dma.size;
            continue;
        }
        let avail = dma.size - skip;
        let to_copy = avail.min(dst.len() - dst_pos);
        unsafe {
            core::ptr::copy_nonoverlapping(dma.va.add(skip), dst.as_mut_ptr().add(dst_pos), to_copy);
        }
        skip = 0;
        dst_pos += to_copy;
    }
    Ok(())
}

#[inline]
pub(crate) fn as_bytes<T: Sized>(value: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts((value as *const T) as *const u8, size_of::<T>()) }
}
