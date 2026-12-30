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
    pub attached_resources: Vec<u32>,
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
    pub byte_size: u64,
    pub backing: Vec<DmaAllocation>,
    pub shm_offset: Option<u64>,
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

/// In-flight async fenced request tracking (so temporary DMA buffers and deferred resource
/// backing pages are reclaimed safely once QEMU finishes processing the virtqueue chain).
struct InFlightSubmission {
    virtio_fence_id: u64,
    wddm_submission_fence: Option<u32>,
    /// Single combined DMA buffer holding both the command request and trailing response header.
    dma: DmaAllocation,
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
    in_flight: BTreeMap<u64, InFlightSubmission>,
    /// Pooled DMA command buffers (4 KiB & 64 KiB) to eliminate per-command
    /// `MmAllocateContiguousMemory`/`MmFreeContiguousMemory` PFN locks and TLB shootdown IPIs.
    free_dma_4k: Vec<DmaAllocation>,
    free_dma_64k: Vec<DmaAllocation>,
    /// Reusable bounce buffers for synchronous control commands (16 KiB each) and cursor commands (4 KiB).
    sync_cmd_dma: DmaAllocation,
    sync_resp_dma: DmaAllocation,
    /// Token of a timed-out sync command still referencing `sync_cmd_dma`/`sync_resp_dma`, if any.
    sync_dma_in_flight_token: Option<u64>,
    cursor_cmd_dma: DmaAllocation,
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
            Self::setup_virtqueue(&mut bus, common, VIRTIO_GPU_QUEUE_CURSOR)?;
        cursorq.set_interrupts_enabled(false);

        // 6. Set DRIVER_OK
        bus.bar_write_u8(
            common.bar,
            common.offset + common_cfg_offset::DEVICE_STATUS as u64,
            status_feat | device_status::DRIVER_OK,
        )?;

        // 7. Read VirtIO-GPU device config (guarding optional blob_alignment against short DEVICE_CFG)
        let config = VirtioGpuConfig {
            events_read: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset)?,
            events_clear: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 4)?,
            num_scanouts: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 8)?,
            num_capsets: bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 12)?,
            blob_alignment: if (negotiated_features & features::VIRTIO_GPU_F_BLOB_ALIGNMENT) != 0
                && dev_cfg.length >= 20
            {
                bus.bar_read_u32(dev_cfg.bar, dev_cfg.offset + 16)
                    .unwrap_or(4096)
                    .max(4096)
            } else {
                4096
            },
        };

        let _ = notify;
        let sync_cmd_dma = bus.alloc_dma(16 * 1024)?;
        let sync_resp_dma = match bus.alloc_dma(16 * 1024) {
            Ok(d) => d,
            Err(e) => {
                bus.free_dma(sync_cmd_dma);
                return Err(DeviceError::Bus(e));
            }
        };
        let cursor_cmd_dma = match bus.alloc_dma(4096) {
            Ok(d) => d,
            Err(e) => {
                bus.free_dma(sync_cmd_dma);
                bus.free_dma(sync_resp_dma);
                return Err(DeviceError::Bus(e));
            }
        };

        let mut free_dma_4k = Vec::with_capacity(64);
        for _ in 0..4 {
            if let Ok(d) = bus.alloc_dma(4096) {
                free_dma_4k.push(d);
            }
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
            in_flight: BTreeMap::new(),
            free_dma_4k,
            free_dma_64k: Vec::with_capacity(16),
            sync_cmd_dma,
            sync_resp_dma,
            sync_dma_in_flight_token: None,
            cursor_cmd_dma,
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
        let chosen_size = if max_size > 256 {
            256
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
        let vq = unsafe { SplitVirtqueue::init(queue_index, chosen_size, notify_off, dma.va, dma.pa) }?;

        let write_u64 = |bus: &B, off_lo: usize, off_hi: usize, val: u64| -> Result<(), VirtioBusError> {
            bus.bar_write_u32(common.bar, common.offset + off_lo as u64, (val & 0xffff_ffff) as u32)?;
            bus.bar_write_u32(common.bar, common.offset + off_hi as u64, (val >> 32) as u32)?;
            Ok(())
        };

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
        !self.in_flight.is_empty()
    }

    fn alloc_cmd_dma(&mut self, min_size: usize) -> Result<DmaAllocation, VirtioBusError> {
        if min_size <= 4096 {
            if let Some(dma) = self.free_dma_4k.pop() {
                return Ok(dma);
            }
            return self.bus.alloc_dma(4096);
        }
        if min_size <= 64 * 1024 {
            if let Some(dma) = self.free_dma_64k.pop() {
                return Ok(dma);
            }
            return self.bus.alloc_dma(64 * 1024);
        }
        self.bus.alloc_dma(min_size)
    }

    fn recycle_cmd_dma(&mut self, dma: DmaAllocation) {
        if dma.size == 4096 && self.free_dma_4k.len() < 64 {
            self.free_dma_4k.push(dma);
        } else if dma.size == 64 * 1024 && self.free_dma_64k.len() < 16 {
            self.free_dma_64k.push(dma);
        } else {
            self.bus.free_dma(dma);
        }
    }

    /// Drains all completed entries from `controlq` and `cursorq` (called in `DxgkDdiDpcRoutine`).
    pub fn process_completed_queues(&mut self) -> Vec<CompletedFence> {
        let mut completed = Vec::new();

        while let Some(used) = self.controlq.pop_used() {
            if self.sync_dma_in_flight_token == Some(used.token) {
                self.sync_dma_in_flight_token = None;
                continue;
            }
            if let Some(sub) = self.in_flight.remove(&used.token) {
                if sub.virtio_fence_id > self.last_completed_fence {
                    self.last_completed_fence = sub.virtio_fence_id;
                }
                if let Some(wf) = sub.wddm_submission_fence {
                    self.advance_wddm_fence(wf);
                }
                completed.push(CompletedFence {
                    virtio_fence_id: sub.virtio_fence_id,
                    wddm_submission_fence: sub.wddm_submission_fence,
                });
                self.recycle_cmd_dma(sub.dma);
                for backing_dma in sub.deferred_free_backing {
                    self.bus.free_dma(backing_dma);
                }
            }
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
        let _ = self.process_completed_queues();
        if virtio_fence_id == 0 || self.last_completed_fence >= virtio_fence_id {
            return false;
        }
        if let Some(sub) = self.in_flight.get_mut(&virtio_fence_id) {
            let should_update = match sub.wddm_submission_fence {
                None => true,
                Some(prev) => (wddm_fence.wrapping_sub(prev) as i32) > 0,
            };
            if should_update {
                sub.wddm_submission_fence = Some(wddm_fence);
            }
            return true;
        }
        false
    }

    /// Synchronously executes a controlq command (optional trailing data) and copies response bytes.
    ///
    /// Reuses pre-allocated `sync_cmd_dma` / `sync_resp_dma` (16 KiB each) so normal commands
    /// perform zero dynamic `MmAllocateContiguousMemory` / `MmFreeContiguousMemory` calls at
    /// `DISPATCH_LEVEL`, and never frees a dynamic DMA buffer if the host times out while the
    /// descriptor is still live in the virtqueue.
    fn send_control_sync(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        resp_len: usize,
    ) -> Result<Vec<u8>, DeviceError> {
        // Reclaim completed async descriptors and apply gentle backpressure if the 256-entry
        // `controlq` ring (128 descriptor pairs) is near saturation under heavy 3D workload.
        let _ = self.process_completed_queues();
        let mut spins = 0u32;
        while self.in_flight.len() >= 96 && spins < 500 {
            self.bus.stall_us(10);
            let _ = self.process_completed_queues();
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
        let push_res = self.controlq.push_chain(
            &[SgEntry {
                phys_addr: cmd_dma.pa,
                len: total_cmd as u32,
            }],
            &[SgEntry {
                phys_addr: resp_dma.pa,
                len: resp_len as u32,
            }],
            sync_token,
        );

        if let Err(e) = push_res {
            if cmd_alloc_needed {
                self.bus.free_dma(cmd_dma);
            }
            if resp_alloc_needed {
                self.bus.free_dma(resp_dma);
            }
            return Err(DeviceError::Virtqueue(e));
        }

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
                if self.sync_dma_in_flight_token == Some(used.token) {
                    self.sync_dma_in_flight_token = None;
                    continue;
                }
                if let Some(sub) = self.in_flight.remove(&used.token) {
                    if sub.virtio_fence_id > self.last_completed_fence {
                        self.last_completed_fence = sub.virtio_fence_id;
                    }
                    if let Some(wf) = sub.wddm_submission_fence {
                        self.advance_wddm_fence(wf);
                    }
                    self.recycle_cmd_dma(sub.dma);
                    for backing_dma in sub.deferred_free_backing {
                        self.bus.free_dma(backing_dma);
                    }
                }
            }
            if found {
                break;
            }
            self.bus.stall_us(10);
        }

        if !found {
            // Do NOT free dynamic cmd_dma/resp_dma on timeout, and if this command used the
            // reusable `sync_cmd_dma`/`sync_resp_dma` buffers, mark them in-flight so later
            // sync commands allocate fresh buffers instead of overwriting active host DMA.
            if !cmd_alloc_needed || !resp_alloc_needed {
                self.sync_dma_in_flight_token = Some(sync_token);
            }
            return Err(DeviceError::CommandTimeout);
        }

        let mut out = Vec::with_capacity(resp_len);
        unsafe {
            out.extend_from_slice(core::slice::from_raw_parts(resp_dma.va, resp_len));
        }

        if cmd_alloc_needed {
            self.bus.free_dma(cmd_dma);
        }
        if resp_alloc_needed {
            self.bus.free_dma(resp_dma);
        }

        if out.len() >= size_of::<VirtioGpuCtrlHdr>() {
            let hdr = unsafe { core::ptr::read_unaligned(out.as_ptr() as *const VirtioGpuCtrlHdr) };
            match VirtioGpuCtrlType::from_u32(hdr.hdr_type) {
                Some(t) if t.is_ok_response() => {}
                _ => return Err(DeviceError::DeviceRejectedCommand(hdr.hdr_type)),
            }
        }

        Ok(out)
    }

    /// Asynchronously submits a fenced controlq command and returns its VirtIO fence ID.
    fn send_control_async_fenced(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        wddm_submission_fence: Option<u32>,
    ) -> Result<u64, DeviceError> {
        self.send_control_async_fenced_with_cleanup(
            cmd_bytes,
            extra_bytes,
            wddm_submission_fence,
            Vec::new(),
        )
    }

    fn send_control_async_fenced_with_cleanup(
        &mut self,
        cmd_bytes: &[u8],
        extra_bytes: Option<&[u8]>,
        wddm_submission_fence: Option<u32>,
        deferred_free_backing: Vec<DmaAllocation>,
    ) -> Result<u64, DeviceError> {
        let _ = self.process_completed_queues();

        let fence_id = self.next_fence_id;
        self.next_fence_id += 1;

        // Reclaim completed async descriptors and apply gentle backpressure if the 256-entry
        // `controlq` ring (128 descriptor pairs) is near saturation under heavy 3D workload.
        let mut spins = 0u32;
        while self.in_flight.len() >= 96 && spins < 500 {
            self.bus.stall_us(10);
            let _ = self.process_completed_queues();
            spins += 1;
        }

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

        if let Err(e) = self.controlq.push_chain(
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
            self.recycle_cmd_dma(dma);
            for b in deferred_free_backing {
                self.bus.free_dma(b);
            }
            return Err(DeviceError::Virtqueue(e));
        }

        self.in_flight.insert(
            fence_id,
            InFlightSubmission {
                virtio_fence_id: fence_id,
                wddm_submission_fence,
                dma,
                deferred_free_backing,
            },
        );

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
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;

        self.contexts.insert(
            ctx_id,
            GpuContext {
                ctx_id,
                capset_id: effective_capset,
                attached_resources: Vec::new(),
            },
        );
        Ok(ctx_id)
    }

    /// Destroys a 3D rendering context (`VIRTIO_GPU_CMD_CTX_DESTROY`).
    pub fn destroy_context(&mut self, ctx_id: u32) -> Result<(), DeviceError> {
        let cmd = VirtioGpuCtxDestroy {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxDestroy, ctx_id),
        };
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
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
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;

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
                byte_size,
                backing: Vec::new(),
                shm_offset: None,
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
        // - Single-sampled resources MUST pass nr_samples = 0 (not 1) to virglrenderer.
        // - Non-zero default bind flags avoid VIRGL invalid-parameter rejections.
        let normalized_samples = if nr_samples <= 1 { 0 } else { nr_samples };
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
            format,
            bind: normalized_bind,
            width,
            height: height.max(1),
            depth: depth.max(1),
            array_size: array_size.max(1),
            last_level,
            nr_samples: normalized_samples,
            flags,
            padding: 0,
        };
        if self.init_complete && normalized_samples == 0 {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
        }

        let byte_size = if target == 0 {
            width as u64
        } else if let Some(pf) = virtio_gpu_proto::format::PipeFormat::from_u32(format) {
            let bpp = pf.bytes_per_pixel().max(1) as u64;
            let slices = (depth.max(1) as u64).saturating_mul(array_size.max(1) as u64);
            if pf.is_block_compressed() {
                (width.div_ceil(4).max(1) as u64)
                    * (height.max(1).div_ceil(4).max(1) as u64)
                    * slices
                    * bpp
            } else {
                (width as u64) * (height.max(1) as u64) * slices * bpp
            }
        } else {
            let slices = (depth.max(1) as u64).saturating_mul(array_size.max(1) as u64);
            (width as u64) * (height.max(1) as u64) * slices * 4
        };

        self.resources.insert(
            res_id,
            GpuResource {
                res_id,
                target,
                format,
                bind: normalized_bind,
                width,
                height: height.max(1),
                depth: depth.max(1),
                is_3d: true,
                is_blob: false,
                byte_size,
                backing: Vec::new(),
                shm_offset: None,
                shm_cache_type: 0,
            },
        );

        if ctx_id != 0 {
            self.ctx_attach_resource(ctx_id, res_id)?;
        }

        Ok(res_id)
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
        let mut entry_bytes = Vec::new();
        let mut nr_entries = 0u32;

        if blob_mem == blob_mem::GUEST || blob_mem == blob_mem::HOST3D_GUEST {
            let dma = self.bus.alloc_dma(size.max(4096) as usize)?;
            let entry = VirtioGpuMemEntry {
                addr: dma.pa,
                length: dma.size as u32,
                padding: 0,
            };
            entry_bytes.extend_from_slice(as_bytes(&entry));
            nr_entries = 1;
            backing_vec.push(dma);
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

        let extra = if entry_bytes.is_empty() {
            None
        } else {
            Some(entry_bytes.as_slice())
        };
        if let Err(e) = self.send_control_sync(as_bytes(&cmd), extra, size_of::<VirtioGpuCtrlHdr>()) {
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
                byte_size: size,
                backing: backing_vec,
                shm_offset: None,
                shm_cache_type: 0,
            },
        );
        Ok(res_id)
    }

    /// Allocates DMA backing pages (using scatter-gather 256 KiB chunks for large 4K/8K resources
    /// so contiguous physical allocation never fails on fragmented VMs) and attaches them via
    /// `VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING`.
    pub fn ensure_backing(&mut self, res_id: u32) -> Result<Vec<DmaAllocation>, DeviceError> {
        let (existing, size) = {
            let res = self.resources.get(&res_id).ok_or(DeviceError::NotFound)?;
            (res.backing.clone(), res.byte_size.max(4096) as usize)
        };
        if !existing.is_empty() {
            return Ok(existing);
        }

        let total_aligned = (size + 4095) & !4095;
        let mut chunks: Vec<DmaAllocation> = Vec::new();
        if total_aligned <= 1024 * 1024 {
            if let Ok(single) = self.bus.alloc_dma(total_aligned) {
                chunks.push(single);
            }
        }
        if chunks.is_empty() {
            // Try progressively smaller contiguous chunk sizes (1 MiB -> 256 KiB -> 64 KiB -> 4 KiB)
            // so 4K/8K textures use ~33 scatter-gather entries instead of thousands while remaining
            // resilient to physical memory fragmentation.
            const CHUNK_TIERS: [usize; 4] = [1024 * 1024, 256 * 1024, 64 * 1024, 4096];
            let mut remaining = total_aligned;
            while remaining > 0 {
                let mut allocated = None;
                for &tier in &CHUNK_TIERS {
                    let want = remaining.min(tier);
                    if let Ok(dma) = self.bus.alloc_dma(want) {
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
                            self.bus.free_dma(c);
                        }
                        return Err(DeviceError::Bus(VirtioBusError::DmaAllocationFailed));
                    }
                }
            }
        }

        let cmd = VirtioGpuResourceAttachBacking {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceAttachBacking),
            resource_id: res_id,
            nr_entries: chunks.len() as u32,
        };
        let mut entries_bytes = Vec::with_capacity(chunks.len() * size_of::<VirtioGpuMemEntry>());
        for dma in &chunks {
            let entry = VirtioGpuMemEntry {
                addr: dma.pa,
                length: dma.size as u32,
                padding: 0,
            };
            entries_bytes.extend_from_slice(as_bytes(&entry));
        }

        let attach_res = if self.init_complete {
            self.send_control_async_fenced(as_bytes(&cmd), Some(&entries_bytes), None)
                .map(|_| ())
        } else {
            self.send_control_sync(
                as_bytes(&cmd),
                Some(&entries_bytes),
                size_of::<VirtioGpuCtrlHdr>(),
            )
            .map(|_| ())
        };
        if let Err(e) = attach_res {
            for c in chunks {
                self.bus.free_dma(c);
            }
            return Err(e);
        }

        if let Some(res) = self.resources.get_mut(&res_id) {
            res.backing = chunks.clone();
        }
        Ok(chunks)
    }

    /// Attaches a resource to a 3D context (`VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE`).
    pub fn ctx_attach_resource(&mut self, ctx_id: u32, res_id: u32) -> Result<(), DeviceError> {
        let cmd = VirtioGpuCtxResource {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxAttachResource, ctx_id),
            resource_id: res_id,
            padding: 0,
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            if !ctx.attached_resources.contains(&res_id) {
                ctx.attached_resources.push(res_id);
            }
        }
        Ok(())
    }

    /// Detaches a resource from a 3D context (`VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE`).
    pub fn ctx_detach_resource(&mut self, ctx_id: u32, res_id: u32) -> Result<(), DeviceError> {
        let cmd = VirtioGpuCtxResource {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdCtxDetachResource, ctx_id),
            resource_id: res_id,
            padding: 0,
        };
        if self.init_complete {
            let _ = self.send_control_async_fenced(as_bytes(&cmd), None, None)?;
        } else {
            self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.attached_resources.retain(|&id| id != res_id);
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
        let cmd = VirtioGpuResourceUnref {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceUnref),
            resource_id: res_id,
            padding: 0,
        };
        let backing = self
            .resources
            .remove(&res_id)
            .map(|r| r.backing)
            .unwrap_or_default();
        if self.init_complete {
            let _ = self.send_control_async_fenced_with_cleanup(
                as_bytes(&cmd),
                None,
                None,
                backing,
            )?;
        } else {
            let res = self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>());
            for dma in backing {
                self.bus.free_dma(dma);
            }
            res?;
        }
        Ok(())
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
        let chunks = self.ensure_backing(res_id)?;
        if let Some(src) = inline_data {
            write_backing_bytes(&chunks, offset as usize, src)?;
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
        self.send_control_async_fenced(as_bytes(&cmd), None, None)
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
        let _ = self.ensure_backing(res_id)?;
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
        let chunks = self.ensure_backing(res_id)?;
        write_backing_bytes(&chunks, offset, src)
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
        let _ = self.ensure_backing(res_id)?;
        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferToHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        self.send_control_async_fenced(as_bytes(&cmd), None, None)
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
        let chunks = self.ensure_backing(res_id)?;
        let cmd = VirtioGpuTransferHost3d {
            hdr: VirtioGpuCtrlHdr::with_ctx(VirtioGpuCtrlType::CmdTransferFromHost3d, ctx_id),
            box3d,
            offset,
            resource_id: res_id,
            level,
            stride,
            layer_stride,
        };
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;

        if let Some(dst) = out_buf {
            read_backing_bytes(&chunks, offset as usize, dst)?;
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

    /// Maps a host-visible blob into the VirtIO-GPU SHM BAR (`VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB`).
    pub fn map_blob(&mut self, res_id: u32) -> Result<(u64, u32), DeviceError> {
        let shm = self
            .caps
            .shm_host_visible
            .ok_or(DeviceError::NotSupported)?;
        let res_size = self
            .resources
            .get(&res_id)
            .ok_or(DeviceError::NotFound)?
            .byte_size;
        let align = self.config.blob_alignment.max(4096) as u64;
        let aligned_offset = (self.shm_cursor + (align - 1)) & !(align - 1);
        let aligned_size = (res_size + (align - 1)) & !(align - 1);
        if aligned_offset + aligned_size > shm.length {
            return Err(DeviceError::OutOfShmSpace);
        }

        let cmd = VirtioGpuResourceMapBlob {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceMapBlob),
            resource_id: res_id,
            padding: 0,
            offset: aligned_offset,
        };
        let resp = self.send_control_sync(
            as_bytes(&cmd),
            None,
            size_of::<VirtioGpuRespMapInfo>(),
        )?;
        let map_info = unsafe { core::ptr::read_unaligned(resp.as_ptr() as *const VirtioGpuRespMapInfo) };
        let cache = map_info.map_info & map_cache::MASK;

        self.shm_cursor = aligned_offset + aligned_size;
        if let Some(res) = self.resources.get_mut(&res_id) {
            res.shm_offset = Some(aligned_offset);
            res.shm_cache_type = cache;
        }
        Ok((aligned_offset, cache))
    }

    /// Unmaps a previously mapped host-visible blob (`VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB`).
    pub fn unmap_blob(&mut self, res_id: u32) -> Result<(), DeviceError> {
        let cmd = VirtioGpuResourceUnmapBlob {
            hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::CmdResourceUnmapBlob),
            resource_id: res_id,
            padding: 0,
        };
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
        if let Some(res) = self.resources.get_mut(&res_id) {
            res.shm_offset = None;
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
        self.send_control_sync(as_bytes(&cmd), None, size_of::<VirtioGpuCtrlHdr>())?;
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

        let dma = self.cursor_cmd_dma;
        unsafe {
            core::ptr::copy_nonoverlapping(
                as_bytes(&cmd).as_ptr(),
                dma.va,
                size_of::<VirtioGpuUpdateCursor>(),
            );
        }
        let push_res = self.cursorq.push_chain(
            &[SgEntry {
                phys_addr: dma.pa,
                len: size_of::<VirtioGpuUpdateCursor>() as u32,
            }],
            &[],
            0,
        );
        if push_res.is_ok() {
            let _ = self.ring_doorbell(self.cursorq.queue_index(), self.cursorq.notify_off());
            // Bounded drain (<= 10 ms) so cursor updates never stall the system
            for _ in 0..2_000 {
                if self.cursorq.pop_used().is_some() {
                    break;
                }
                self.bus.stall_us(5);
            }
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
            let _ = self.process_completed_queues();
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
            let _ = self.bus.bar_write_u8(
                common.bar,
                common.offset + common_cfg_offset::DEVICE_STATUS as u64,
                device_status::RESET,
            );
            for _ in 0..5_000 {
                if self
                    .bus
                    .bar_read_u8(
                        common.bar,
                        common.offset + common_cfg_offset::DEVICE_STATUS as u64,
                    )
                    .unwrap_or(0)
                    == 0
                {
                    break;
                }
                self.bus.stall_us(10);
            }
        }

        let in_flight_keys: Vec<u64> = self.in_flight.keys().copied().collect();
        for k in in_flight_keys {
            if let Some(sub) = self.in_flight.remove(&k) {
                self.bus.free_dma(sub.dma);
                for backing_dma in sub.deferred_free_backing {
                    self.bus.free_dma(backing_dma);
                }
            }
        }
        while let Some(dma) = self.free_dma_4k.pop() {
            self.bus.free_dma(dma);
        }
        while let Some(dma) = self.free_dma_64k.pop() {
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
