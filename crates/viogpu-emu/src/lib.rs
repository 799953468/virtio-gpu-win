//! Software QEMU `virtio-vga-gl` PCI Device + VirGL/Venus Renderer Emulator.
//!
//! Emulates a full VirtIO 1.2 Modern PCI device with split virtqueues (`controlq`, `cursorq`),
//! SHM host-visible BAR, EDID, VirGL / VirGL2 / Venus capsets, 3D resources, and VirGL command
//! decoding — allowing the real `VirtioGpuDevice` and `UmdDevice` stack to execute end-to-end
//! without requiring a live VM.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::rc::Rc;

use viogpu_abi::ViogpuStatus;
use viogpu3d_umd::transport::EscapeTransport;
use virtio_gpu_device::{DmaAllocation, VirtioBusError, VirtioGpuDevice, VirtioHardwareBus};
use virtio_gpu_proto::gpu::*;
use virtio_gpu_proto::pci::*;
use virtio_gpu_proto::venus::{VenusCapset, VENUS_WIRE_FORMAT_VERSION};
use virtio_gpu_proto::virgl::{VirglCmd, VirglDecoder, VirglObjectType};
use virtio_gpu_proto::virtqueue::{desc_flags, VirtqDesc, VirtqUsedElem};

/// Recorded telemetry from the emulated QEMU host renderer for test verification.
#[derive(Debug, Default, Clone)]
pub struct EmuStats {
    pub total_control_cmds: u64,
    pub total_cursor_cmds: u64,
    pub contexts_created: u32,
    pub resources_created_3d: u32,
    pub blobs_created: u32,
    pub blobs_mapped: u32,
    pub submit_3d_calls: u32,
    pub virgl_packets_decoded: u32,
    pub virgl_shaders_created: Vec<String>,
    pub virgl_clears: Vec<[f32; 4]>,
    pub virgl_draws: u32,
    pub virgl_dispatches: u32,
    pub virgl_inline_writes: u32,
    pub scanout_flushes: u32,
    pub set_scanout_calls: u32,
    pub last_fence_completed: u64,
    pub dma_alloc_count: u64,
    pub dma_free_count: u64,
}

#[derive(Debug, Default, Clone)]
struct QueueRegs {
    size: u16,
    enable: u16,
    notify_off: u16,
    desc_pa: u64,
    avail_pa: u64,
    used_pa: u64,
    last_avail_idx: u16,
    used_idx: u16,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct HostResource {
    width: u32,
    height: u32,
    data: Vec<u8>,
    backing_sg: Vec<(u64, usize)>,
    mapped_shm_offset: Option<u64>,
}

struct EmuInner {
    pci_cfg: [u8; 256],
    device_features: u64,
    driver_features: u64,
    device_feature_select: u32,
    driver_feature_select: u32,
    device_status: u8,
    isr_status: u8,
    queue_select: u16,
    queues: [QueueRegs; 2],
    shm_bar_size: u64,
    edid_blob: [u8; 128],
    contexts: BTreeMap<u32, u32>, // ctx_id -> capset_id
    resources: BTreeMap<u32, HostResource>,
    dma_regions: BTreeMap<u64, Vec<u8>>,
    next_dma_pa: u64,
    stats: EmuStats,
    virgl_only_host: bool,
    short_device_cfg: bool,
    strict_virgl_validation: bool,
}

/// Emulated QEMU `virtio-vga-gl` PCI bus implementing `VirtioHardwareBus`.
#[derive(Clone)]
pub struct QemuVirtioGpuBus {
    inner: Rc<RefCell<EmuInner>>,
}

impl Default for QemuVirtioGpuBus {
    fn default() -> Self {
        Self::new()
    }
}

impl QemuVirtioGpuBus {
    pub fn new() -> Self {
        let mut pci_cfg = [0u8; 256];

        // Vendor ID (0x1AF4), Device ID (0x1050), Status (PCI_STATUS_CAP_LIST), Cap Ptr (0x40)
        pci_cfg[0..2].copy_from_slice(&VIRTIO_PCI_VENDOR_ID.to_le_bytes());
        pci_cfg[2..4].copy_from_slice(&VIRTIO_PCI_DEVICE_ID_GPU.to_le_bytes());
        pci_cfg[6..8].copy_from_slice(&PCI_STATUS_CAP_LIST.to_le_bytes());
        pci_cfg[0x34] = 0x40;

        // Capability 1 @ 0x40: COMMON_CFG (BAR 4, offset 0x0000, len 0x1000)
        write_pci_cap(&mut pci_cfg, 0x40, 0x50, 16, VirtioPciCapType::CommonCfg as u8, 4, 0, 0x0000, 0x1000);
        // Capability 2 @ 0x50: NOTIFY_CFG (BAR 4, offset 0x1000, len 0x1000, mult=4)
        write_pci_cap(&mut pci_cfg, 0x50, 0x64, 20, VirtioPciCapType::NotifyCfg as u8, 4, 0, 0x1000, 0x1000);
        pci_cfg[0x60..0x64].copy_from_slice(&4u32.to_le_bytes());
        // Capability 3 @ 0x64: ISR_CFG (BAR 4, offset 0x2000, len 0x1000)
        write_pci_cap(&mut pci_cfg, 0x64, 0x74, 16, VirtioPciCapType::IsrCfg as u8, 4, 0, 0x2000, 0x1000);
        // Capability 4 @ 0x74: DEVICE_CFG (BAR 4, offset 0x3000, len 0x1000)
        write_pci_cap(&mut pci_cfg, 0x74, 0x84, 16, VirtioPciCapType::DeviceCfg as u8, 4, 0, 0x3000, 0x1000);
        // Capability 5 @ 0x84: SHARED_MEMORY_CFG (BAR 2, id=1 HOST_VISIBLE, offset 0, len 64 MiB)
        let shm_size: u64 = 64 * 1024 * 1024;
        write_pci_cap(
            &mut pci_cfg,
            0x84,
            0x00,
            24,
            VirtioPciCapType::SharedMemoryCfg as u8,
            2,
            shm_id::HOST_VISIBLE,
            0,
            shm_size as u32,
        );
        pci_cfg[0x94..0x98].copy_from_slice(&0u32.to_le_bytes());
        pci_cfg[0x98..0x9C].copy_from_slice(&((shm_size >> 32) as u32).to_le_bytes());

        let mut q0 = QueueRegs::default();
        q0.size = 128;
        q0.notify_off = 0;
        let mut q1 = QueueRegs::default();
        q1.size = 32;
        q1.notify_off = 1;

        let inner = EmuInner {
            pci_cfg,
            device_features: features::VIRTIO_F_VERSION_1
                | features::VIRTIO_GPU_F_VIRGL
                | features::VIRTIO_GPU_F_EDID
                | features::VIRTIO_GPU_F_RESOURCE_UUID
                | features::VIRTIO_GPU_F_RESOURCE_BLOB
                | features::VIRTIO_GPU_F_CONTEXT_INIT
                | features::VIRTIO_GPU_F_BLOB_ALIGNMENT,
            driver_features: 0,
            device_feature_select: 0,
            driver_feature_select: 0,
            device_status: 0,
            isr_status: 0,
            queue_select: 0,
            queues: [q0, q1],
            shm_bar_size: shm_size,
            edid_blob: build_valid_edid_1920x1080(),
            contexts: BTreeMap::new(),
            resources: BTreeMap::new(),
            dma_regions: BTreeMap::new(),
            next_dma_pa: 0x1000_0000,
            stats: EmuStats::default(),
            virgl_only_host: false,
            short_device_cfg: false,
            strict_virgl_validation: true,
        };

        Self {
            inner: Rc::new(RefCell::new(inner)),
        }
    }

    /// Creates an emulated host with real-world QEMU/virglrenderer quirks:
    /// - Only `VIRGL` capset (no `VIRGL2` or `VENUS`), plus a zero-size capset entry
    /// - Short 16-byte `DEVICE_CFG` capability (no `blob_alignment` register)
    /// - Strict `virglrenderer` validation rejecting `nr_samples == 1` or `bind == 0`
    pub fn new_virgl_only_quirky() -> Self {
        let bus = Self::new();
        {
            let mut inner = bus.inner.borrow_mut();
            inner.virgl_only_host = true;
            inner.short_device_cfg = true;
            inner.strict_virgl_validation = true;
            // Shrink DEVICE_CFG length at PCI cap 0x74 from 0x1000 to 16 bytes
            inner.pci_cfg[0x74 + 12..0x74 + 16].copy_from_slice(&16u32.to_le_bytes());
        }
        bus
    }

    pub fn stats(&self) -> EmuStats {
        self.inner.borrow().stats.clone()
    }
}

fn write_pci_cap(
    cfg: &mut [u8; 256],
    off: usize,
    next: u8,
    len: u8,
    cfg_type: u8,
    bar: u8,
    id: u8,
    bar_off: u32,
    bar_len: u32,
) {
    cfg[off] = PCI_CAP_ID_VNDR;
    cfg[off + 1] = next;
    cfg[off + 2] = len;
    cfg[off + 3] = cfg_type;
    cfg[off + 4] = bar;
    cfg[off + 5] = id;
    cfg[off + 8..off + 12].copy_from_slice(&bar_off.to_le_bytes());
    cfg[off + 12..off + 16].copy_from_slice(&bar_len.to_le_bytes());
}

fn build_valid_edid_1920x1080() -> [u8; 128] {
    let mut edid = [0u8; 128];
    edid[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    edid[8..10].copy_from_slice(&[0x49, 0x14]); // "RHT" Red Hat
    edid[18] = 1; // EDID 1.4
    edid[19] = 4;
    let sum: u8 = edid[0..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    edid[127] = 0u8.wrapping_sub(sum);
    edid
}

impl EmuInner {
    fn resolve_pa_mut(&mut self, pa: u64, len: usize) -> Option<*mut u8> {
        for (&base, buf) in &mut self.dma_regions {
            if pa >= base && (pa - base) as usize + len <= buf.len() {
                let off = (pa - base) as usize;
                return Some(unsafe { buf.as_mut_ptr().add(off) });
            }
        }
        None
    }

    fn read_guest_bytes(&mut self, pa: u64, len: usize) -> Option<Vec<u8>> {
        let ptr = self.resolve_pa_mut(pa, len)?;
        let mut out = vec![0u8; len];
        unsafe {
            core::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
        }
        Some(out)
    }

    fn write_guest_bytes(&mut self, pa: u64, data: &[u8]) -> bool {
        if let Some(ptr) = self.resolve_pa_mut(pa, data.len()) {
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            }
            true
        } else {
            false
        }
    }

    fn process_queue_notify(&mut self, q_idx: usize) {
        if q_idx >= self.queues.len() || self.queues[q_idx].enable == 0 {
            return;
        }
        loop {
            let (qsize, desc_pa, avail_pa, used_pa, last_avail) = {
                let q = &self.queues[q_idx];
                (q.size, q.desc_pa, q.avail_pa, q.used_pa, q.last_avail_idx)
            };

            let avail_idx_bytes = match self.read_guest_bytes(avail_pa + 2, 2) {
                Some(b) => b,
                None => break,
            };
            let avail_idx = u16::from_le_bytes([avail_idx_bytes[0], avail_idx_bytes[1]]);
            if last_avail == avail_idx {
                break;
            }

            let ring_slot = (last_avail % qsize) as u64;
            let head_bytes = match self.read_guest_bytes(avail_pa + 4 + ring_slot * 2, 2) {
                Some(b) => b,
                None => break,
            };
            let head = u16::from_le_bytes([head_bytes[0], head_bytes[1]]);
            self.queues[q_idx].last_avail_idx = last_avail.wrapping_add(1);

            // Gather readable & writable descriptor chains
            let mut req_bytes = Vec::new();
            let mut resp_segs: Vec<(u64, usize)> = Vec::new();
            let mut curr = head;
            for _ in 0..qsize {
                let d_raw = match self.read_guest_bytes(desc_pa + (curr as u64) * 16, 16) {
                    Some(b) => b,
                    None => break,
                };
                let desc = unsafe { core::ptr::read_unaligned(d_raw.as_ptr() as *const VirtqDesc) };
                if (desc.flags & desc_flags::WRITE) != 0 {
                    resp_segs.push((desc.addr, desc.len as usize));
                } else if let Some(chunk) = self.read_guest_bytes(desc.addr, desc.len as usize) {
                    req_bytes.extend_from_slice(&chunk);
                }
                if (desc.flags & desc_flags::NEXT) != 0 {
                    curr = desc.next;
                } else {
                    break;
                }
            }

            let resp_bytes = if q_idx == VIRTIO_GPU_QUEUE_CONTROL as usize {
                self.stats.total_control_cmds += 1;
                self.execute_control_command(&req_bytes)
            } else {
                self.stats.total_cursor_cmds += 1;
                Vec::new()
            };

            let mut written = 0usize;
            for (addr, seg_len) in resp_segs {
                if written >= resp_bytes.len() {
                    break;
                }
                let n = seg_len.min(resp_bytes.len() - written);
                self.write_guest_bytes(addr, &resp_bytes[written..written + n]);
                written += n;
            }

            let used_idx = self.queues[q_idx].used_idx;
            let used_slot = (used_idx % qsize) as u64;
            let used_elem = VirtqUsedElem {
                id: head as u32,
                len: written as u32,
            };
            let elem_bytes = unsafe {
                core::slice::from_raw_parts(
                    (&used_elem as *const VirtqUsedElem) as *const u8,
                    size_of::<VirtqUsedElem>(),
                )
            };
            self.write_guest_bytes(used_pa + 4 + used_slot * 8, elem_bytes);
            let next_used = used_idx.wrapping_add(1);
            self.queues[q_idx].used_idx = next_used;
            self.write_guest_bytes(used_pa + 2, &next_used.to_le_bytes());
            self.isr_status |= isr_status::QUEUE_INTERRUPT;
        }
    }

    fn execute_control_command(&mut self, req: &[u8]) -> Vec<u8> {
        if req.len() < size_of::<VirtioGpuCtrlHdr>() {
            return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, 0, 0);
        }
        let hdr = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuCtrlHdr) };
        let fence_id = if (hdr.flags & VIRTIO_GPU_FLAG_FENCE) != 0 {
            if hdr.fence_id > self.stats.last_fence_completed {
                self.stats.last_fence_completed = hdr.fence_id;
            }
            hdr.fence_id
        } else {
            0
        };

        match VirtioGpuCtrlType::from_u32(hdr.hdr_type) {
            Some(VirtioGpuCtrlType::CmdGetDisplayInfo) => {
                let mut resp = VirtioGpuRespDisplayInfo::default();
                resp.hdr = VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::RespOkDisplayInfo);
                resp.pmodes[0] = VirtioGpuDisplayOne {
                    r: VirtioGpuRect {
                        x: 0,
                        y: 0,
                        width: 1920,
                        height: 1080,
                    },
                    enabled: 1,
                    flags: 0,
                };
                struct_to_vec(&resp)
            }
            Some(VirtioGpuCtrlType::CmdGetEdid) => {
                let mut resp = VirtioGpuRespEdid::default();
                resp.hdr = VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::RespOkEdid);
                resp.size = self.edid_blob.len() as u32;
                resp.edid[..self.edid_blob.len()].copy_from_slice(&self.edid_blob);
                struct_to_vec(&resp)
            }
            Some(VirtioGpuCtrlType::CmdGetCapsetInfo) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuGetCapsetInfo) };
                let (cid, ver, sz) = if self.virgl_only_host {
                    match cmd.capset_index {
                        0 => (capset::VIRGL, 1, 64),
                        1 => (capset::DRM, 0, 0), // zero-size capset quirk
                        _ => return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id),
                    }
                } else {
                    match cmd.capset_index {
                        0 => (capset::VIRGL, 1, 64),
                        1 => (capset::VIRGL2, 2, 128),
                        2 => (capset::VENUS, 0, size_of::<VenusCapset>() as u32),
                        _ => return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id),
                    }
                };
                let resp = VirtioGpuRespCapsetInfo {
                    hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::RespOkCapsetInfo),
                    capset_id: cid,
                    capset_max_version: ver,
                    capset_max_size: sz,
                    padding: 0,
                };
                struct_to_vec(&resp)
            }
            Some(VirtioGpuCtrlType::CmdGetCapset) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuGetCapset) };
                // On quirky host, require version 0 fallback for VIRGL
                if self.virgl_only_host && cmd.capset_version != 0 {
                    return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id);
                }
                let mut out = struct_to_vec(&VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::RespOkCapset));
                match cmd.capset_id {
                    capset::VIRGL => out.extend_from_slice(&[0u8; 64]),
                    capset::VIRGL2 => out.extend_from_slice(&[0u8; 128]),
                    capset::VENUS => {
                        let venus = VenusCapset {
                            wire_format_version: VENUS_WIRE_FORMAT_VERSION,
                            vk_xml_version: (1 << 22) | (3 << 12),
                            vk_ext_command_serialization_spec_version: 1,
                            vk_mesa_venus_protocol_spec_version: 1,
                            supports_blob_id_0: 1,
                            allow_vk_wait_syncs: 1,
                            supports_multiple_timelines: 1,
                            ..VenusCapset::default()
                        };
                        out.extend_from_slice(&struct_to_vec(&venus));
                    }
                    _ => return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id),
                }
                out
            }
            Some(VirtioGpuCtrlType::CmdCtxCreate) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuCtxCreate) };
                if self.virgl_only_host && cmd.context_init != 0 && cmd.context_init != capset::VIRGL {
                    return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id);
                }
                self.contexts.insert(cmd.hdr.ctx_id, cmd.context_init);
                self.stats.contexts_created += 1;
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdCtxDestroy) => {
                self.contexts.remove(&hdr.ctx_id);
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdCtxAttachResource)
            | Some(VirtioGpuCtrlType::CmdCtxDetachResource) => {
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceCreate2d) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceCreate2d) };
                let sz = (cmd.width as usize).saturating_mul(cmd.height as usize).saturating_mul(4);
                self.resources.insert(
                    cmd.resource_id,
                    HostResource {
                        width: cmd.width,
                        height: cmd.height,
                        data: vec![0u8; sz.min(64 * 1024 * 1024)],
                        backing_sg: Vec::new(),
                        mapped_shm_offset: None,
                    },
                );
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceCreate3d) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceCreate3d) };
                if self.strict_virgl_validation && (cmd.nr_samples == 1 || cmd.bind == 0) {
                    return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id);
                }
                let sz = if cmd.target == 0 {
                    cmd.width as usize
                } else {
                    (cmd.width as usize)
                        .saturating_mul(cmd.height.max(1) as usize)
                        .saturating_mul(4)
                };
                self.resources.insert(
                    cmd.resource_id,
                    HostResource {
                        width: cmd.width,
                        height: cmd.height,
                        data: vec![0u8; sz.min(64 * 1024 * 1024)],
                        backing_sg: Vec::new(),
                        mapped_shm_offset: None,
                    },
                );
                self.stats.resources_created_3d += 1;
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceCreateBlob) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceCreateBlob) };
                self.resources.insert(
                    cmd.resource_id,
                    HostResource {
                        width: cmd.size as u32,
                        height: 1,
                        data: vec![0u8; (cmd.size as usize).min(64 * 1024 * 1024)],
                        backing_sg: Vec::new(),
                        mapped_shm_offset: None,
                    },
                );
                self.stats.blobs_created += 1;
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceUnref) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceUnref) };
                self.resources.remove(&cmd.resource_id);
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceAttachBacking) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceAttachBacking) };
                let off = size_of::<VirtioGpuResourceAttachBacking>();
                let entry_sz = size_of::<VirtioGpuMemEntry>();
                let mut sg = Vec::new();
                for i in 0..(cmd.nr_entries as usize) {
                    let pos = off + i * entry_sz;
                    if pos + entry_sz > req.len() {
                        break;
                    }
                    let entry = unsafe {
                        core::ptr::read_unaligned(req.as_ptr().add(pos) as *const VirtioGpuMemEntry)
                    };
                    sg.push((entry.addr, entry.length as usize));
                }
                if !sg.is_empty() {
                    if let Some(res) = self.resources.get_mut(&cmd.resource_id) {
                        res.backing_sg = sg;
                    }
                }
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdTransferToHost3d) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuTransferHost3d) };
                let (sg, res_len) = self
                    .resources
                    .get(&cmd.resource_id)
                    .map(|r| (r.backing_sg.clone(), r.data.len()))
                    .unwrap_or_default();
                let start_off = cmd.offset as usize;
                let row_bytes = if cmd.stride > 0 {
                    cmd.stride as usize
                } else {
                    (cmd.box3d.w as usize).saturating_mul(4)
                };
                let est_len = if cmd.box3d.h <= 1 && cmd.box3d.d <= 1 && cmd.stride == 0 {
                    cmd.box3d.w as usize
                } else {
                    row_bytes
                        .saturating_mul(cmd.box3d.h.max(1) as usize)
                        .saturating_mul(cmd.box3d.d.max(1) as usize)
                };
                let transfer_end = if est_len > 0 {
                    start_off.saturating_add(est_len).min(res_len)
                } else {
                    res_len
                };
                if !sg.is_empty() && start_off < transfer_end {
                    let mut sg_pos = 0usize;
                    let mut updates: Vec<(usize, Vec<u8>)> = Vec::new();
                    for (pa, len) in sg {
                        let sg_end = sg_pos.saturating_add(len);
                        let ov_start = sg_pos.max(start_off);
                        let ov_end = sg_end.min(transfer_end);
                        if ov_start < ov_end {
                            let local_off = ov_start - sg_pos;
                            let take = ov_end - ov_start;
                            if let Some(chunk) = self.read_guest_bytes(pa + local_off as u64, take) {
                                updates.push((ov_start, chunk));
                            }
                        }
                        sg_pos = sg_end;
                        if sg_pos >= transfer_end {
                            break;
                        }
                    }
                    if let Some(res) = self.resources.get_mut(&cmd.resource_id) {
                        for (off, chunk) in updates {
                            let end = (off + chunk.len()).min(res.data.len());
                            if off < end {
                                res.data[off..end].copy_from_slice(&chunk[..(end - off)]);
                            }
                        }
                    }
                }
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdTransferFromHost3d) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuTransferHost3d) };
                let copy_info = self.resources.get(&cmd.resource_id).map(|r| {
                    let start_off = (cmd.offset as usize).min(r.data.len());
                    let row_bytes = if cmd.stride > 0 {
                        cmd.stride as usize
                    } else {
                        (cmd.box3d.w as usize).saturating_mul(4)
                    };
                    let est_len = if cmd.box3d.h <= 1 && cmd.box3d.d <= 1 && cmd.stride == 0 {
                        cmd.box3d.w as usize
                    } else {
                        row_bytes
                            .saturating_mul(cmd.box3d.h.max(1) as usize)
                            .saturating_mul(cmd.box3d.d.max(1) as usize)
                    };
                    let end_off = if est_len > 0 {
                        start_off.saturating_add(est_len).min(r.data.len())
                    } else {
                        r.data.len()
                    };
                    (
                        r.backing_sg.clone(),
                        start_off,
                        r.data[start_off..end_off].to_vec(),
                    )
                });
                if let Some((sg, start_off, slice)) = copy_info {
                    let transfer_end = start_off + slice.len();
                    let mut sg_pos = 0usize;
                    for (pa, len) in sg {
                        let sg_end = sg_pos.saturating_add(len);
                        let ov_start = sg_pos.max(start_off);
                        let ov_end = sg_end.min(transfer_end);
                        if ov_start < ov_end {
                            let local_off = ov_start - sg_pos;
                            let src_off = ov_start - start_off;
                            let take = ov_end - ov_start;
                            self.write_guest_bytes(
                                pa + local_off as u64,
                                &slice[src_off..src_off + take],
                            );
                        }
                        sg_pos = sg_end;
                        if sg_pos >= transfer_end {
                            break;
                        }
                    }
                }
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdSubmit3d) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuCmdSubmit) };
                let payload_off = size_of::<VirtioGpuCmdSubmit>();
                let payload_end = (payload_off + cmd.size as usize).min(req.len());
                let payload = &req[payload_off..payload_end];
                self.stats.submit_3d_calls += 1;
                self.decode_virgl_stream(payload);
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceMapBlob) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceMapBlob) };
                if cmd.offset >= self.shm_bar_size {
                    return make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidParameter, hdr.flags, fence_id);
                }
                if let Some(res) = self.resources.get_mut(&cmd.resource_id) {
                    res.mapped_shm_offset = Some(cmd.offset);
                    self.stats.blobs_mapped += 1;
                    let resp = VirtioGpuRespMapInfo {
                        hdr: VirtioGpuCtrlHdr::new(VirtioGpuCtrlType::RespOkMapInfo),
                        map_info: map_cache::WC,
                        padding: 0,
                    };
                    struct_to_vec(&resp)
                } else {
                    make_hdr_resp(VirtioGpuCtrlType::RespErrInvalidResourceId, hdr.flags, fence_id)
                }
            }
            Some(VirtioGpuCtrlType::CmdResourceUnmapBlob) => {
                let cmd = unsafe { core::ptr::read_unaligned(req.as_ptr() as *const VirtioGpuResourceUnmapBlob) };
                if let Some(res) = self.resources.get_mut(&cmd.resource_id) {
                    res.mapped_shm_offset = None;
                }
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdSetScanout) => {
                self.stats.set_scanout_calls += 1;
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            Some(VirtioGpuCtrlType::CmdResourceFlush) => {
                self.stats.scanout_flushes += 1;
                make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id)
            }
            _ => make_hdr_resp(VirtioGpuCtrlType::RespOkNodata, hdr.flags, fence_id),
        }
    }

    fn decode_virgl_stream(&mut self, bytes: &[u8]) {
        let dwords: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let mut dec = VirglDecoder::new(&dwords);
        while let Some(Ok(pkt)) = dec.next_packet() {
            self.stats.virgl_packets_decoded += 1;
            match (pkt.cmd, pkt.obj) {
                (Some(VirglCmd::CreateObject), Some(VirglObjectType::Shader)) => {
                    if pkt.payload.len() > 5 {
                        let mut text_bytes = Vec::new();
                        for &w in &pkt.payload[5..] {
                            text_bytes.extend_from_slice(&w.to_le_bytes());
                        }
                        if let Some(nul) = text_bytes.iter().position(|&b| b == 0) {
                            text_bytes.truncate(nul);
                        }
                        if let Ok(s) = String::from_utf8(text_bytes) {
                            self.stats.virgl_shaders_created.push(s);
                        }
                    }
                }
                (Some(VirglCmd::Clear), _) => {
                    if pkt.payload.len() >= 5 {
                        self.stats.virgl_clears.push([
                            f32::from_bits(pkt.payload[1]),
                            f32::from_bits(pkt.payload[2]),
                            f32::from_bits(pkt.payload[3]),
                            f32::from_bits(pkt.payload[4]),
                        ]);
                    }
                }
                (Some(VirglCmd::DrawVbo), _) => {
                    self.stats.virgl_draws += 1;
                }
                (Some(VirglCmd::LaunchGrid), _) => {
                    self.stats.virgl_dispatches += 1;
                }
                (Some(VirglCmd::ResourceInlineWrite), _) => {
                    self.stats.virgl_inline_writes += 1;
                }
                _ => {}
            }
        }
    }
}

fn make_hdr_resp(t: VirtioGpuCtrlType, flags: u32, fence_id: u64) -> Vec<u8> {
    let mut hdr = VirtioGpuCtrlHdr::new(t);
    hdr.flags = flags;
    hdr.fence_id = fence_id;
    struct_to_vec(&hdr)
}

fn struct_to_vec<T: Sized>(val: &T) -> Vec<u8> {
    unsafe { core::slice::from_raw_parts((val as *const T) as *const u8, size_of::<T>()).to_vec() }
}

impl VirtioHardwareBus for QemuVirtioGpuBus {
    fn pci_read_u8(&self, offset: u16) -> Result<u8, VirtioBusError> {
        let inner = self.inner.borrow();
        inner
            .pci_cfg
            .get(offset as usize)
            .copied()
            .ok_or(VirtioBusError::OutOfBoundsAccess)
    }

    fn pci_read_u16(&self, offset: u16) -> Result<u16, VirtioBusError> {
        let b0 = self.pci_read_u8(offset)?;
        let b1 = self.pci_read_u8(offset + 1)?;
        Ok(u16::from_le_bytes([b0, b1]))
    }

    fn pci_read_u32(&self, offset: u16) -> Result<u32, VirtioBusError> {
        let b0 = self.pci_read_u8(offset)?;
        let b1 = self.pci_read_u8(offset + 1)?;
        let b2 = self.pci_read_u8(offset + 2)?;
        let b3 = self.pci_read_u8(offset + 3)?;
        Ok(u32::from_le_bytes([b0, b1, b2, b3]))
    }

    fn bar_read_u8(&self, bar: u8, offset: u64) -> Result<u8, VirtioBusError> {
        let mut inner = self.inner.borrow_mut();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        if offset == common_cfg_offset::DEVICE_STATUS as u64 {
            return Ok(inner.device_status);
        }
        if offset == 0x2000 {
            let val = inner.isr_status;
            inner.isr_status = 0; // Read-to-clear per VirtIO 1.2 spec
            return Ok(val);
        }
        Ok(0)
    }

    fn bar_read_u16(&self, bar: u8, offset: u64) -> Result<u16, VirtioBusError> {
        let inner = self.inner.borrow();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        let q = &inner.queues[inner.queue_select.min(1) as usize];
        match offset as usize {
            common_cfg_offset::NUM_QUEUES => Ok(2),
            common_cfg_offset::QUEUE_SIZE => Ok(q.size),
            common_cfg_offset::QUEUE_NOTIFY_OFF => Ok(q.notify_off),
            common_cfg_offset::QUEUE_ENABLE => Ok(q.enable),
            _ => Ok(0),
        }
    }

    fn bar_read_u32(&self, bar: u8, offset: u64) -> Result<u32, VirtioBusError> {
        let inner = self.inner.borrow();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        match offset {
            0x04 => {
                if inner.device_feature_select == 0 {
                    Ok((inner.device_features & 0xffff_ffff) as u32)
                } else {
                    Ok((inner.device_features >> 32) as u32)
                }
            }
            0x3000 => Ok(0),       // events_read
            0x3004 => Ok(0),       // events_clear
            0x3008 => Ok(1),       // num_scanouts
            0x300C => Ok(if inner.virgl_only_host { 2 } else { 3 }), // num_capsets
            0x3010 => {
                if inner.short_device_cfg {
                    Err(VirtioBusError::OutOfBoundsAccess)
                } else {
                    Ok(4096) // blob_alignment
                }
            }
            _ => Ok(0),
        }
    }

    fn bar_write_u8(&self, bar: u8, offset: u64, val: u8) -> Result<(), VirtioBusError> {
        let mut inner = self.inner.borrow_mut();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        if offset == common_cfg_offset::DEVICE_STATUS as u64 {
            if val == device_status::RESET {
                inner.device_status = 0;
            } else {
                inner.device_status = val;
            }
        }
        Ok(())
    }

    fn bar_write_u16(&self, bar: u8, offset: u64, val: u16) -> Result<(), VirtioBusError> {
        let mut inner = self.inner.borrow_mut();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        if (0x1000..0x2000).contains(&offset) {
            inner.process_queue_notify(val as usize);
            return Ok(());
        }
        match offset as usize {
            common_cfg_offset::QUEUE_SELECT => inner.queue_select = val,
            common_cfg_offset::QUEUE_SIZE => {
                let idx = inner.queue_select.min(1) as usize;
                inner.queues[idx].size = val;
            }
            common_cfg_offset::QUEUE_ENABLE => {
                let idx = inner.queue_select.min(1) as usize;
                inner.queues[idx].enable = val;
            }
            _ => {}
        }
        Ok(())
    }

    fn bar_write_u32(&self, bar: u8, offset: u64, val: u32) -> Result<(), VirtioBusError> {
        let mut inner = self.inner.borrow_mut();
        if bar != 4 {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        let qidx = inner.queue_select.min(1) as usize;
        match offset as usize {
            common_cfg_offset::DEVICE_FEATURE_SELECT => inner.device_feature_select = val,
            common_cfg_offset::DRIVER_FEATURE_SELECT => inner.driver_feature_select = val,
            common_cfg_offset::DRIVER_FEATURE => {
                if inner.driver_feature_select == 0 {
                    inner.driver_features =
                        (inner.driver_features & 0xffff_ffff_0000_0000) | (val as u64);
                } else {
                    inner.driver_features =
                        (inner.driver_features & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
                }
            }
            common_cfg_offset::QUEUE_DESC_LO => {
                inner.queues[qidx].desc_pa =
                    (inner.queues[qidx].desc_pa & 0xffff_ffff_0000_0000) | (val as u64);
            }
            common_cfg_offset::QUEUE_DESC_HI => {
                inner.queues[qidx].desc_pa =
                    (inner.queues[qidx].desc_pa & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            common_cfg_offset::QUEUE_DRIVER_LO => {
                inner.queues[qidx].avail_pa =
                    (inner.queues[qidx].avail_pa & 0xffff_ffff_0000_0000) | (val as u64);
            }
            common_cfg_offset::QUEUE_DRIVER_HI => {
                inner.queues[qidx].avail_pa =
                    (inner.queues[qidx].avail_pa & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            common_cfg_offset::QUEUE_DEVICE_LO => {
                inner.queues[qidx].used_pa =
                    (inner.queues[qidx].used_pa & 0xffff_ffff_0000_0000) | (val as u64);
            }
            common_cfg_offset::QUEUE_DEVICE_HI => {
                inner.queues[qidx].used_pa =
                    (inner.queues[qidx].used_pa & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            _ => {}
        }
        Ok(())
    }

    fn alloc_dma(&mut self, size: usize) -> Result<DmaAllocation, VirtioBusError> {
        let mut inner = self.inner.borrow_mut();
        let aligned = (size.max(4096) + 4095) & !4095;
        let pa = inner.next_dma_pa;
        inner.next_dma_pa += aligned as u64 + 4096;
        let mut buf = vec![0u8; aligned];
        let va = buf.as_mut_ptr();
        inner.dma_regions.insert(pa, buf);
        inner.stats.dma_alloc_count += 1;
        Ok(DmaAllocation {
            va,
            pa,
            size: aligned,
        })
    }

    fn free_dma(&mut self, alloc: DmaAllocation) {
        let mut inner = self.inner.borrow_mut();
        if inner.dma_regions.remove(&alloc.pa).is_some() {
            inner.stats.dma_free_count += 1;
        }
    }

    fn stall_us(&self, _us: u32) {}
}

/// Bridges `viogpu3d-umd::EscapeTransport` directly into a `VirtioGpuDevice<QemuVirtioGpuBus>`.
pub struct EmulatedKmdTransport {
    pub device: Box<VirtioGpuDevice<QemuVirtioGpuBus>>,
}

// Safety: Used in single-threaded / test harness contexts.
unsafe impl Send for EmulatedKmdTransport {}

impl EmulatedKmdTransport {
    pub fn new() -> (Self, QemuVirtioGpuBus) {
        let bus = QemuVirtioGpuBus::new();
        let bus_handle = bus.clone();
        let device = VirtioGpuDevice::init(bus).expect("emulated VirtIO-GPU init failed");
        (Self { device }, bus_handle)
    }
}

impl EscapeTransport for EmulatedKmdTransport {
    fn escape(&mut self, data: &mut [u8]) -> Result<(), ViogpuStatus> {
        match self.device.handle_escape(data) {
            ViogpuStatus::Ok => Ok(()),
            err => Err(err),
        }
    }
}
