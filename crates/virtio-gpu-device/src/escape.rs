//! `DxgkDdiEscape` dispatcher translating `viogpu-abi` requests into `VirtioGpuDevice` operations.

use core::mem::size_of;

use viogpu_abi::*;
use virtio_gpu_proto::gpu::VirtioGpuRect;

use crate::bus::VirtioHardwareBus;
use crate::device::{DeviceError, VirtioGpuDevice};

impl<B: VirtioHardwareBus> VirtioGpuDevice<B> {
    /// Processes an in/out `DxgkDdiEscape` buffer conforming to `viogpu-abi`.
    pub fn handle_escape(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeHeader>() {
            return ViogpuStatus::BufferTooSmall;
        }

        let header = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeHeader) };
        let opcode = match header.validate() {
            Ok(op) => op,
            Err(status) => {
                write_escape_status(buf, status);
                return status;
            }
        };

        let status = match opcode {
            ViogpuEscapeOpcode::QueryAdapterCaps => self.esc_query_adapter_caps(buf),
            ViogpuEscapeOpcode::GetCapset => self.esc_get_capset(buf),
            ViogpuEscapeOpcode::CreateContext => self.esc_create_context(buf),
            ViogpuEscapeOpcode::DestroyContext => self.esc_destroy_context(buf),
            ViogpuEscapeOpcode::CreateResource3d => self.esc_create_resource_3d(buf),
            ViogpuEscapeOpcode::CreateBlob => self.esc_create_blob(buf),
            ViogpuEscapeOpcode::DestroyResource => self.esc_resource_op(buf, ResourceOpKind::Destroy),
            ViogpuEscapeOpcode::AttachResource => self.esc_resource_op(buf, ResourceOpKind::Attach),
            ViogpuEscapeOpcode::DetachResource => self.esc_resource_op(buf, ResourceOpKind::Detach),
            ViogpuEscapeOpcode::TransferToHost3d => self.esc_transfer_3d(buf, true),
            ViogpuEscapeOpcode::TransferFromHost3d => self.esc_transfer_3d(buf, false),
            ViogpuEscapeOpcode::Submit3d => self.esc_submit_3d(buf),
            ViogpuEscapeOpcode::WaitFence => self.esc_fence(buf, true),
            ViogpuEscapeOpcode::PollFence => self.esc_fence(buf, false),
            ViogpuEscapeOpcode::MapBlob => self.esc_map_blob(buf, true),
            ViogpuEscapeOpcode::UnmapBlob => self.esc_map_blob(buf, false),
            ViogpuEscapeOpcode::FlushScanout | ViogpuEscapeOpcode::PresentBlit => {
                self.esc_flush_scanout(buf)
            }
            ViogpuEscapeOpcode::GetResourceInfo => self.esc_get_resource_info(buf),
            ViogpuEscapeOpcode::ReportUmdDiag | ViogpuEscapeOpcode::ReportUmdLog => ViogpuStatus::Ok,
        };

        write_escape_status(buf, status);
        status
    }

    fn esc_query_adapter_caps(&self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeAdapterCaps>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut cap_flags = 0u32;
        if self.supports_virgl() {
            cap_flags |= adapter_cap_flags::VIRGL_3D;
        }
        if self.supports_edid() {
            cap_flags |= adapter_cap_flags::EDID;
        }
        if self.supports_blob() {
            cap_flags |= adapter_cap_flags::RESOURCE_BLOB;
        }
        if self.supports_context_init() {
            cap_flags |= adapter_cap_flags::CONTEXT_INIT;
        }
        if self.supports_venus() {
            cap_flags |= adapter_cap_flags::VENUS_VULKAN;
        }
        if self.shm_bar_size() > 0 {
            cap_flags |= adapter_cap_flags::HOST_VISIBLE_SHM;
        }

        let (w, h) = self.active_scanout_resolution();
        let out = ViogpuEscapeAdapterCaps {
            header: ViogpuEscapeHeader::new(
                ViogpuEscapeOpcode::QueryAdapterCaps,
                size_of::<ViogpuEscapeAdapterCaps>() as u32,
            ),
            negotiated_features: self.negotiated_features,
            cap_flags,
            num_scanouts: self.config.num_scanouts,
            num_capsets: self.capsets.len() as u32,
            blob_alignment: self.config.blob_alignment,
            shm_bar_size: self.shm_bar_size(),
            active_scanout_width: w,
            active_scanout_height: h,
            last_completed_fence: self.last_completed_fence,
            driver_version_major: 0,
            driver_version_minor: 7,
            driver_version_patch: 18,
            reserved: 0,
        };
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeAdapterCaps, out);
        }
        ViogpuStatus::Ok
    }

    fn esc_get_capset(&self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeGetCapset>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeGetCapset) };
        let entry = match self.capsets.get(req.capset_index as usize) {
            Some(c) => c,
            None => return ViogpuStatus::NotFound,
        };
        req.capset_id = entry.capset_id;
        req.capset_version = entry.max_version;
        req.capset_size = entry.data.len() as u32;

        let hdr_sz = size_of::<ViogpuEscapeGetCapset>();
        let avail = buf.len() - hdr_sz;
        let copy_len = avail.min(entry.data.len());
        buf[hdr_sz..hdr_sz + copy_len].copy_from_slice(&entry.data[..copy_len]);
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeGetCapset, req);
        }
        ViogpuStatus::Ok
    }

    fn esc_create_context(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeCreateContext>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeCreateContext) };
        let len = (req.name_len as usize).min(req.debug_name.len());
        let name = core::str::from_utf8(&req.debug_name[..len]).unwrap_or("viogpu3d-ctx");
        match self.create_context(req.capset_id, name) {
            Ok(ctx_id) => {
                req.out_ctx_id = ctx_id;
                unsafe {
                    core::ptr::write_unaligned(
                        buf.as_mut_ptr() as *mut ViogpuEscapeCreateContext,
                        req,
                    );
                }
                ViogpuStatus::Ok
            }
            Err(e) => map_device_err(e),
        }
    }

    fn esc_destroy_context(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeDestroyContext>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeDestroyContext) };
        match self.destroy_context(req.ctx_id) {
            Ok(()) => ViogpuStatus::Ok,
            Err(e) => map_device_err(e),
        }
    }

    fn esc_create_resource_3d(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeCreateResource3d>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req = unsafe {
            core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeCreateResource3d)
        };
        match self.create_resource_3d(
            req.ctx_id,
            req.target,
            req.format,
            req.bind,
            req.width,
            req.height,
            req.depth,
            req.array_size,
            req.last_level,
            req.nr_samples,
            req.flags,
        ) {
            Ok(res_id) => {
                req.out_res_id = res_id;
                unsafe {
                    core::ptr::write_unaligned(
                        buf.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d,
                        req,
                    );
                }
                ViogpuStatus::Ok
            }
            Err(e) => map_device_err(e),
        }
    }

    fn esc_create_blob(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeCreateBlob>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeCreateBlob) };
        match self.create_blob(
            req.ctx_id,
            req.blob_mem,
            req.blob_flags,
            req.blob_id,
            req.size,
        ) {
            Ok(res_id) => {
                req.out_res_id = res_id;
                unsafe {
                    core::ptr::write_unaligned(
                        buf.as_mut_ptr() as *mut ViogpuEscapeCreateBlob,
                        req,
                    );
                }
                ViogpuStatus::Ok
            }
            Err(e) => map_device_err(e),
        }
    }

    fn esc_resource_op(&mut self, buf: &mut [u8], kind: ResourceOpKind) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeResourceOp>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeResourceOp) };
        let res = match kind {
            ResourceOpKind::Destroy => self.destroy_resource(req.res_id),
            ResourceOpKind::Attach => self.ctx_attach_resource(req.ctx_id, req.res_id),
            ResourceOpKind::Detach => self.ctx_detach_resource(req.ctx_id, req.res_id),
        };
        match res {
            Ok(()) => ViogpuStatus::Ok,
            Err(e) => map_device_err(e),
        }
    }

    fn esc_transfer_3d(&mut self, buf: &mut [u8], to_host: bool) -> ViogpuStatus {
        let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
        if buf.len() < hdr_sz {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeTransfer3d) };
        let data_len = req.data_size as usize;
        if hdr_sz + data_len > buf.len() {
            return ViogpuStatus::BufferTooSmall;
        }

        if to_host {
            let data = if data_len > 0 {
                Some(&buf[hdr_sz..hdr_sz + data_len])
            } else {
                None
            };
            match self.transfer_to_host_3d(
                req.ctx_id,
                req.res_id,
                req.box3d,
                req.offset,
                req.level,
                req.stride,
                req.layer_stride,
                data,
            ) {
                Ok(fence_id) => {
                    req.out_fence_id = fence_id;
                    unsafe {
                        core::ptr::write_unaligned(
                            buf.as_mut_ptr() as *mut ViogpuEscapeTransfer3d,
                            req,
                        );
                    }
                    ViogpuStatus::Ok
                }
                Err(e) => map_device_err(e),
            }
        } else {
            let out = if data_len > 0 {
                Some(&mut buf[hdr_sz..hdr_sz + data_len])
            } else {
                None
            };
            match self.transfer_from_host_3d(
                req.ctx_id,
                req.res_id,
                req.box3d,
                req.offset,
                req.level,
                req.stride,
                req.layer_stride,
                out,
            ) {
                Ok(()) => ViogpuStatus::Ok,
                Err(e) => map_device_err(e),
            }
        }
    }

    fn esc_submit_3d(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        let hdr_sz = size_of::<ViogpuEscapeSubmit3d>();
        if buf.len() < hdr_sz {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeSubmit3d) };
        let cmd_len = req.cmd_size as usize;
        if cmd_len > VIOGPU_MAX_INLINE_SUBMIT_BYTES || hdr_sz + cmd_len > buf.len() {
            return ViogpuStatus::InvalidParameter;
        }
        let cmd_slice = &buf[hdr_sz..hdr_sz + cmd_len];
        match self.submit_3d(req.ctx_id, cmd_slice, req.ring_idx, None) {
            Ok(fence_id) => {
                req.out_fence_id = fence_id;
                unsafe {
                    core::ptr::write_unaligned(
                        buf.as_mut_ptr() as *mut ViogpuEscapeSubmit3d,
                        req,
                    );
                }
                ViogpuStatus::Ok
            }
            Err(e) => map_device_err(e),
        }
    }

    fn esc_fence(&mut self, buf: &mut [u8], wait: bool) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeFence>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeFence) };
        let target_fence = if req.fence_id == u64::MAX {
            self.last_submitted_fence()
        } else {
            req.fence_id
        };
        let signaled = if wait {
            let max_iters = (req.timeout_ms.max(1)).saturating_mul(50);
            self.wait_fence(target_fence, max_iters)
        } else {
            let _ = self.drain_completed_queues();
            self.last_completed_fence >= target_fence
        };
        req.signaled = u32::from(signaled);
        req.last_completed_fence = self.last_completed_fence;
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeFence, req);
        }
        if wait && !signaled {
            ViogpuStatus::Timeout
        } else {
            ViogpuStatus::Ok
        }
    }

    fn esc_map_blob(&mut self, buf: &mut [u8], do_map: bool) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeMapBlob>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeMapBlob) };
        if do_map {
            match self.map_blob(req.res_id) {
                Ok((offset, cache)) => {
                    req.shm_offset = offset;
                    req.cache_type = cache;
                    req.mapped_size = self
                        .resources
                        .get(&req.res_id)
                        .map_or(0, |r| r.byte_size);
                    unsafe {
                        core::ptr::write_unaligned(
                            buf.as_mut_ptr() as *mut ViogpuEscapeMapBlob,
                            req,
                        );
                    }
                    ViogpuStatus::Ok
                }
                Err(e) => map_device_err(e),
            }
        } else {
            match self.unmap_blob(req.res_id) {
                Ok(()) => ViogpuStatus::Ok,
                Err(e) => map_device_err(e),
            }
        }
    }

    fn esc_flush_scanout(&mut self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeFlushScanout>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeFlushScanout) };
        let rect = if req.rect.width == 0 || req.rect.height == 0 {
            let (w, h) = self.active_scanout_resolution();
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            }
        } else {
            req.rect
        };
        // Batch `SET_SCANOUT` + `RESOURCE_FLUSH` asynchronously in a single doorbell VMEXIT so
        // callers never spin up to 200 ms at `DISPATCH_LEVEL` holding `adapter.lock` on every frame.
        match self.set_scanout_and_flush_async(req.scanout_id, req.res_id, rect) {
            Ok(_) => ViogpuStatus::Ok,
            Err(e) => map_device_err(e),
        }
    }

    fn esc_get_resource_info(&self, buf: &mut [u8]) -> ViogpuStatus {
        if buf.len() < size_of::<ViogpuEscapeResourceInfo>() {
            return ViogpuStatus::BufferTooSmall;
        }
        let mut req =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeResourceInfo) };
        let res = match self.resources.get(&req.res_id) {
            Some(r) => r,
            None => return ViogpuStatus::NotFound,
        };
        req.target = res.target;
        req.format = res.format;
        req.bind = res.bind;
        req.width = res.width;
        req.height = res.height;
        req.depth = res.depth;
        req.is_blob = u32::from(res.is_blob);
        req.byte_size = res.byte_size;
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeResourceInfo, req);
        }
        ViogpuStatus::Ok
    }
}

enum ResourceOpKind {
    Destroy,
    Attach,
    Detach,
}

fn write_escape_status(buf: &mut [u8], status: ViogpuStatus) {
    if buf.len() >= size_of::<ViogpuEscapeHeader>() {
        let mut hdr = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeHeader) };
        hdr.status = status as i32;
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeHeader, hdr);
        }
    }
}

fn map_device_err(e: DeviceError) -> ViogpuStatus {
    match e {
        DeviceError::NotSupported => ViogpuStatus::NotSupported,
        DeviceError::InvalidParameter => ViogpuStatus::InvalidParameter,
        DeviceError::NotFound => ViogpuStatus::NotFound,
        DeviceError::CommandTimeout => ViogpuStatus::Timeout,
        DeviceError::OutOfShmSpace => ViogpuStatus::OutOfMemory,
        _ => ViogpuStatus::DeviceError,
    }
}
