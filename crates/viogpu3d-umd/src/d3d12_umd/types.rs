//! Core D3D12 UMD state, VirGL GPU context wrapper, handle/resource types, and state mappers.

//! Windows WDDM 2.0 Direct3D 12 User-Mode Display Driver (`OpenAdapter12`).
//!
//! Implements `D3D12DDI_SUPPORTED_0003` (`0x000C0002_00080000`, Feature Level 11.0 / 11.1)
//! backed by VirGL 3D (`VIRGL2`) + DXBC SM4/SM5.0/SM5.1 -> Gallium TGSI translation and
//! `viogpu3d.sys` WDDM 2.0 kernel callbacks / Escape transport.

#![allow(clippy::missing_safety_doc, clippy::too_many_arguments, unused_imports)]

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use virtio_gpu_proto::format::{
    dxgi_format_surface_layout, DxgiFormat, PipeBindFlags, PipeBlendFactor, PipeBlendFunc,
    PipeClearFlags, PipeCompareFunc, PipeCullFace, PipeFormat, PipePolygonMode, PipePrimType,
    PipeShaderType, PipeStencilOp, PipeTexFilter, PipeTexMipFilter, PipeTexWrap, PipeTextureTarget,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuBox, VirtioGpuRect};
use virtio_gpu_proto::virgl::{
    VirglBlitInfo, VirglBlendState, VirglDrawVbo, VirglDsaState, VirglEncoder, VirglObjectType,
    VirglRasterizerState, VirglRtBlendState, VirglSamplerState, VirglScissor, VirglShaderBuffer,
    VirglStencilFace, VirglVertexBuffer, VirglVertexElement, VirglViewport, VIRGL_MAX_COLOR_BUFS,
};
use wddm_sys::d3d12_umd::*;
use wddm_sys::nt::{
    BOOL, DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, HANDLE, HRESULT, PVOID, RECT, SIZE_T, S_OK, UINT,
};
use wddm_sys::umd::{
    D3DDDICB_ALLOCATE, D3DDDICB_CREATECONTEXTVIRTUAL, D3DDDICB_DEALLOCATE2,
    D3DDDICB_QUERYADAPTERINFO, D3DDDI_ALLOCATIONINFO, D3DDDI_ALLOCATIONINFO2,
    D3DDDI_DEVICECALLBACKS, D3DKMT_HANDLE, DXGI1_1_DDI_BASE_FUNCTIONS, DXGI1_3_DDI_BASE_FUNCTIONS,
    DXGI1_4_DDI_BASE_FUNCTIONS, DXGI_DDI_ARG_BLT, DXGI_DDI_ARG_BLT1,
    DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT,
    DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT, DXGI_DDI_ARG_OFFERRESOURCES, DXGI_DDI_ARG_PRESENT,
    DXGI_DDI_ARG_PRESENT1, DXGI_DDI_ARG_QUERYRESOURCERESIDENCY, DXGI_DDI_ARG_RECLAIMRESOURCES,
    DXGI_DDI_ARG_RESOLVESHAREDRESOURCE, DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES,
    DXGI_DDI_ARG_TRIMRESIDENCYSET,
};

use crate::drv_slot;
use crate::dxbc_to_tgsi::translate_dxbc_to_tgsi_with_sigs;
use crate::format_caps::{compute_format_support_caps, compute_msaa_quality_levels};
use crate::kmt_mem;
use crate::transport::{
    escape_attach_resource, escape_create_context, escape_create_resource_3d_ex,
    escape_destroy_context, escape_destroy_resource, escape_detach_resource, escape_flush_scanout,
    escape_query_virgl_max_samples, escape_transfer_from_host_3d, escape_transfer_to_host_3d,
    escape_wait_fence, D3dkmtTransport, EscapeTransport, WddmCallbackTransport,
};
use crate::virgl_ctx;


pub(super) const E_NOTIMPL: HRESULT = -2147467263i32; // 0x80004001

#[link(name = "kernel32")]
extern "system" {
    pub(super) fn QueryPerformanceCounter(lp_performance_count: *mut i64) -> BOOL;
}

#[inline]
pub(super) fn query_monotonic_timestamp() -> u64 {
    let mut counter: i64 = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
    }
    (counter as u64).max(1)
}

pub(super) static D3D12_TRACE_ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("VIOGPU_UMD_TRACE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
});

#[inline]
pub(super) fn d3d12_trace_enabled() -> bool {
    *D3D12_TRACE_ENABLED
}

#[inline]
pub(super) fn should_enable_virgl_d3d12_for_process() -> bool {
    let disabled = std::env::var("VIOGPU_DISABLE_D3D12_UMD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    !disabled
}

#[inline]
pub(super) const fn align_up_u64(v: u64, align: u64) -> u64 {
    if align <= 1 {
        return v;
    }
    let rem = v % align;
    if rem == 0 {
        v
    } else {
        v.saturating_add(align - rem)
    }
}

#[inline]
pub(super) const fn align_up_u32(v: u32, align: u32) -> u32 {
    if align <= 1 {
        return v;
    }
    let rem = v % align;
    if rem == 0 {
        v
    } else {
        v.saturating_add(align - rem)
    }
}

// ---------------------------------------------------------------------------
// Core Adapter & Device State
// ---------------------------------------------------------------------------

pub(super) struct D3D12AdapterShared {
    /// Runtime table handle supplied in `pfnFillDDITable(COMMAND_LIST_3D, ..., hRTTable)` and
    /// registered on every created command list via `pfnSetCommandListDDITableCb`.
    pub(super) cmdlist_hrt_table: AtomicUsize,
}

pub(super) struct D3D12Adapter {
    pub(super) h_rt_adapter: D3D12DDI_HRTADAPTER,
    pub(super) _callbacks: *const wddm_sys::umd::D3DDDI_ADAPTERCALLBACKS,
    pub(super) shared: Arc<D3D12AdapterShared>,
}

pub(super) struct GpuVaEntry {
    pub(super) base: u64,
    pub(super) size: u64,
    pub(super) res_ptr: *mut D3D12Resource,
}

unsafe impl Send for GpuVaEntry {}

pub(super) struct PendingReadback {
    pub(super) res_ptr: *mut D3D12Resource,
    pub(super) off: u64,
    pub(super) len: u64,
}

unsafe impl Send for PendingReadback {}

pub(super) struct D3D12GpuState {
    pub(super) transport: Box<dyn EscapeTransport>,
    pub(super) ctx_id: u32,
    pub(super) encoder: VirglEncoder,
    pub(super) next_obj_handle: u32,
    pub(super) next_gpu_va: u64,
    pub(super) gpu_va_map: Vec<GpuVaEntry>,
    pub(super) pending_readbacks: Vec<PendingReadback>,
    pub(super) last_submitted_fence: u64,
    pub(super) default_blend_handle: u32,
    pub(super) default_rs_handle: u32,
    pub(super) default_dsa_handle: u32,
    pub(super) root_const_ubo_res: u32,
    pub(super) scratch_srv_handles: HashMap<(u32, u32, u32, u32, u32, u32), u32>,
}

impl D3D12GpuState {
    pub(super) fn new(mut transport: Box<dyn EscapeTransport>) -> (Self, u32) {
        let ctx_id =
            escape_create_context(transport.as_mut(), capset::VIRGL2, "viogpu3d-d3d12").unwrap_or(0);
        let host_max_samples = if ctx_id != 0 {
            escape_query_virgl_max_samples(transport.as_mut())
        } else {
            4
        };
        let mut encoder = VirglEncoder::with_capacity(1024);
        encoder.create_sub_ctx(1);
        encoder.set_sub_ctx(1);
        encoder.set_sample_mask(0xFFFF_FFFF);
        encoder.create_blend(1, &VirglBlendState::default());
        encoder.create_rasterizer(2, &VirglRasterizerState::default());
        encoder.create_dsa(3, &VirglDsaState::default());
        encoder.bind_object(VirglObjectType::Blend, 1);
        encoder.bind_object(VirglObjectType::Rasterizer, 2);
        encoder.bind_object(VirglObjectType::Dsa, 3);
        (
            Self {
                transport,
                ctx_id,
                encoder,
                next_obj_handle: 16,
                next_gpu_va: 0x0000_0010_0000_0000,
                gpu_va_map: Vec::new(),
                pending_readbacks: Vec::new(),
                last_submitted_fence: 0,
                default_blend_handle: 1,
                default_rs_handle: 2,
                default_dsa_handle: 3,
                root_const_ubo_res: 0,
                scratch_srv_handles: HashMap::new(),
            },
            host_max_samples,
        )
    }

    pub(super) fn alloc_obj(&mut self) -> u32 {
        let h = self.next_obj_handle;
        self.next_obj_handle = self.next_obj_handle.wrapping_add(1).max(16);
        h
    }

    pub(super) fn alloc_synthetic_gpu_va(&mut self, byte_size: u64) -> u64 {
        let aligned = align_up_u64(byte_size.max(65536), 65536);
        let va = self.next_gpu_va;
        self.next_gpu_va = self.next_gpu_va.saturating_add(aligned);
        va
    }

    pub(super) fn register_gpu_va(&mut self, base: u64, size: u64, res_ptr: *mut D3D12Resource) {
        if base == 0 || size == 0 || res_ptr.is_null() {
            return;
        }
        self.gpu_va_map.retain(|e| e.res_ptr != res_ptr);
        self.gpu_va_map.push(GpuVaEntry {
            base,
            size,
            res_ptr,
        });
    }

    pub(super) fn unregister_gpu_va(&mut self, res_ptr: *mut D3D12Resource) {
        self.gpu_va_map.retain(|e| e.res_ptr != res_ptr);
    }

    pub(super) fn resolve_gpu_va(&self, va: u64) -> Option<(*mut D3D12Resource, u64)> {
        if va == 0 {
            return None;
        }
        for e in &self.gpu_va_map {
            if va >= e.base && va < e.base.saturating_add(e.size) {
                return Some((e.res_ptr, va - e.base));
            }
        }
        None
    }

    pub(super) fn flush_virgl(&mut self) -> Result<u64, viogpu_abi::ViogpuStatus> {
        let fence = virgl_ctx::flush_virgl_encoder_chunked(
            self.transport.as_mut(),
            self.ctx_id,
            &mut self.encoder,
            self.last_submitted_fence,
        )?;
        self.last_submitted_fence = fence;
        Ok(fence)
    }

    pub(super) fn wait_idle(&mut self) {
        let _ = self.flush_virgl();
        if self.ctx_id != 0 && self.last_submitted_fence != 0 {
            let _ = escape_wait_fence(self.transport.as_mut(), self.last_submitted_fence, 2000);
        }
    }

    pub(super) fn queue_readback(&mut self, res_ptr: *mut D3D12Resource, off: u64, len: u64) {
        if res_ptr.is_null() || len == 0 {
            return;
        }
        self.pending_readbacks
            .push(PendingReadback { res_ptr, off, len });
    }

    pub(super) fn purge_pending_readbacks(&mut self, res_ptr: *mut D3D12Resource) {
        self.pending_readbacks.retain(|p| p.res_ptr != res_ptr);
    }

    pub(super) unsafe fn flush_pending_readbacks(&mut self) {
        if self.pending_readbacks.is_empty() || self.ctx_id == 0 {
            self.pending_readbacks.clear();
            return;
        }
        self.wait_idle();
        let items = core::mem::take(&mut self.pending_readbacks);
        let ctx_id = self.ctx_id;
        for p in items {
            if p.res_ptr.is_null() {
                continue;
            }
            let r = &*p.res_ptr;
            if r.is_cpu_visible && !r.cpu_ptr.is_null() && r.host_res_id != 0 && p.len > 0 {
                let o = (p.off as usize).min(r.byte_size as usize);
                let n = (p.len as usize).min((r.byte_size as usize).saturating_sub(o));
                if n > 0 {
                    let slice = core::slice::from_raw_parts_mut(r.cpu_ptr.add(o), n);
                    let _ = escape_transfer_from_host_3d(
                        self.transport.as_mut(),
                        ctx_id,
                        r.host_res_id,
                        VirtioGpuBox {
                            x: o as u32,
                            y: 0,
                            z: 0,
                            w: n as u32,
                            h: 1,
                            d: 1,
                        },
                        0,
                        0,
                        n as u32,
                        0,
                        slice,
                    );
                }
            }
        }
    }
}

impl D3D12GpuState {
    pub(super) fn ensure_root_const_ubo(&mut self) -> u32 {
        if self.root_const_ubo_res != 0 || self.ctx_id == 0 {
            return self.root_const_ubo_res;
        }
        if let Ok(res_id) = escape_create_resource_3d_ex(
            self.transport.as_mut(),
            self.ctx_id,
            PipeTextureTarget::Buffer as u32,
            PipeFormat::R8Unorm as u32,
            PipeBindFlags::CONSTANT_BUFFER,
            4096,
            1,
            1,
            1,
            0,
            0,
        ) {
            self.root_const_ubo_res = res_id;
        }
        self.root_const_ubo_res
    }
}

impl Drop for D3D12GpuState {
    fn drop(&mut self) {
        if self.ctx_id != 0 {
            let _ = self.flush_virgl();
            if self.root_const_ubo_res != 0 {
                let _ = escape_destroy_resource(
                    self.transport.as_mut(),
                    self.ctx_id,
                    self.root_const_ubo_res,
                );
                self.root_const_ubo_res = 0;
            }
            let _ = escape_destroy_context(self.transport.as_mut(), self.ctx_id);
        }
    }
}

pub struct D3D12Device {
    pub(super) h_rt_device: D3D12DDI_HRTDEVICE,
    pub(super) kt_callbacks: *const D3DDDI_DEVICECALLBACKS,
    pub(super) um_callbacks: *const D3D12DDI_CORELAYER_DEVICECALLBACKS_0003,
    pub(super) adapter_shared: Arc<D3D12AdapterShared>,
    pub(super) host_max_samples: u32,
    pub(super) h_paging_queue: D3DKMT_HANDLE,
    pub(super) _h_paging_sync_object: D3DKMT_HANDLE,
    pub(super) cmd_buf_alloc: D3DKMT_HANDLE,
    pub(super) cmd_buf_gpu_va: u64,
    pub(super) gpu: Mutex<D3D12GpuState>,
}

impl D3D12Device {
    pub(super) unsafe fn submit_kmt_noop(&self, h_context: HANDLE, written_primary: D3DKMT_HANDLE) {
        self.submit_kmt_with_fence(h_context, written_primary, 0, 0);
    }

    pub(super) unsafe fn submit_kmt_with_fence(
        &self,
        h_context: HANDLE,
        written_primary: D3DKMT_HANDLE,
        ctx_id: u32,
        virtio_fence_id: u64,
    ) {
        kmt_mem::submit_virtual_command_with_fence(
            self.kt_callbacks,
            self.h_rt_device.handle,
            self.cmd_buf_gpu_va,
            h_context,
            written_primary,
            ctx_id,
            virtio_fence_id,
        );
    }
}

impl Drop for D3D12Device {
    fn drop(&mut self) {
        unsafe {
            kmt_mem::free_gpu_va(
                self.kt_callbacks,
                self.h_rt_device.handle,
                self.cmd_buf_gpu_va,
                4096,
            );
            kmt_mem::deallocate_kmt_handle(
                self.kt_callbacks,
                self.h_rt_device.handle,
                self.cmd_buf_alloc,
            );
            kmt_mem::destroy_paging_queue(
                self.kt_callbacks,
                self.h_rt_device.handle,
                self.h_paging_queue,
            );
        }
    }
}

#[inline]
pub(super) unsafe fn get_dev<'a>(h_dev: D3D12DDI_HDEVICE) -> Option<&'a D3D12Device> {
    drv_slot::get_ref(h_dev.pDrvPrivate)
}

// ---------------------------------------------------------------------------
// Driver Private Objects
// ---------------------------------------------------------------------------

pub(super) struct D3D12ElementLayout {
    pub(super) _elements: Vec<D3D12DDIARG_INPUT_ELEMENT_DESC>,
    pub(super) virgl_handle: u32,
}

pub(super) struct D3D12StateObj {
    pub(super) virgl_handle: u32,
    pub(super) obj_type: VirglObjectType,
}

pub(super) struct D3D12Shader {
    pub(super) virgl_handle: u32,
    pub(super) stage: PipeShaderType,
    pub(super) sampler_pairs: Vec<(u32, u32)>,
    pub(super) cbv_bindings: Vec<(u32, u32, u32)>,
    pub(super) srv_bindings: Vec<(u32, u32, u32)>,
    pub(super) sampler_bindings: Vec<(u32, u32, u32)>,
    pub(super) uav_bindings: Vec<(u32, u32, u32)>,
    pub(super) cs_block_size: [u32; 3],
}

#[derive(Clone)]
pub(super) enum RootParamDef {
    DescriptorTable {
        ranges: Vec<D3D12DDI_DESCRIPTOR_RANGE>,
        visibility: u32,
    },
    Constants {
        shader_reg: u32,
        reg_space: u32,
        num_32bit_values: u32,
        visibility: u32,
    },
    Cbv {
        shader_reg: u32,
        reg_space: u32,
        visibility: u32,
    },
    Srv {
        shader_reg: u32,
        reg_space: u32,
        visibility: u32,
    },
    Uav {
        shader_reg: u32,
        reg_space: u32,
        visibility: u32,
    },
}

pub(super) struct StaticSamplerDef {
    pub(super) shader_reg: u32,
    pub(super) reg_space: u32,
    pub(super) visibility: u32,
    pub(super) virgl_handle: u32,
}

pub(super) struct D3D12RootSignature {
    pub(super) params: Vec<RootParamDef>,
    pub(super) static_samplers: Vec<StaticSamplerDef>,
}

pub(super) struct D3D12PipelineState {
    pub(super) vs: *mut D3D12Shader,
    pub(super) ps: *mut D3D12Shader,
    pub(super) gs: *mut D3D12Shader,
    pub(super) hs: *mut D3D12Shader,
    pub(super) ds: *mut D3D12Shader,
    pub(super) cs: *mut D3D12Shader,
    pub(super) root_sig: *mut D3D12RootSignature,
    pub(super) blend_handle: u32,
    pub(super) sample_mask: u32,
    pub(super) rs_handle: u32,
    pub(super) dsa_handle: u32,
    pub(super) element_layout: *mut D3D12ElementLayout,
}

#[allow(dead_code)]
pub(super) struct D3D12Heap {
    pub(super) byte_size: u64,
    pub(super) alignment: u64,
    pub(super) memory_pool: u32,
    pub(super) cpu_page_property: u32,
    pub(super) flags: u32,
    pub(super) cpu_backing: Option<Box<[u8]>>,
    pub(super) km_alloc_handle: D3DKMT_HANDLE,
    pub(super) km_resource_handle: D3DKMT_HANDLE,
    pub(super) gpu_va_base: u64,
    pub(super) owns_kmt_alloc: bool,
}

#[allow(dead_code)]
pub(super) struct D3D12Resource {
    pub(super) host_res_id: u32,
    pub(super) kmd_owns_host_res: bool,
    pub(super) km_alloc_handle: D3DKMT_HANDLE,
    pub(super) km_resource_handle: D3DKMT_HANDLE,
    pub(super) gpu_va: u64,
    pub(super) byte_size: u64,
    pub(super) resource_type: u32,
    pub(super) target: PipeTextureTarget,
    pub(super) raw_dxgi_format: u32,
    pub(super) pipe_format: PipeFormat,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) depth: u32,
    pub(super) array_size: u32,
    pub(super) mip_levels: u32,
    pub(super) nr_samples: u32,
    pub(super) layout: u32,
    pub(super) row_pitch: u32,
    pub(super) slice_pitch: u32,
    pub(super) is_cpu_visible: bool,
    pub(super) is_readback: bool,
    pub(super) is_primary: bool,
    pub(super) cpu_ptr: *mut u8,
    pub(super) owned_cpu_backing: Option<Box<[u8]>>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) enum DescriptorKind {
    Empty = 0,
    Cbv = 1,
    Srv = 2,
    Uav = 3,
    Sampler = 4,
    Rtv = 5,
    Dsv = 6,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct D3D12Descriptor {
    pub(super) kind: u32,
    pub(super) format: u32,
    pub(super) dim: u32,
    pub(super) virgl_handle: u32,
    pub(super) res_ptr: u64,
    pub(super) gpu_va_or_first_elem: u64,
    pub(super) num_elems_or_size: u32,
    pub(super) stride: u32,
    pub(super) mip_slice: u32,
    pub(super) mip_levels: u32,
    pub(super) first_array_slice: u32,
    pub(super) array_size: u32,
    pub(super) flags: u32,
    pub(super) _pad: u32,
}

impl Default for D3D12Descriptor {
    fn default() -> Self {
        Self {
            kind: DescriptorKind::Empty as u32,
            format: 0,
            dim: 0,
            virgl_handle: 0,
            res_ptr: 0,
            gpu_va_or_first_elem: 0,
            num_elems_or_size: 0,
            stride: 0,
            mip_slice: 0,
            mip_levels: 1,
            first_array_slice: 0,
            array_size: 1,
            flags: 0,
            _pad: 0,
        }
    }
}

#[allow(dead_code)]
pub(super) struct D3D12DescriptorHeap {
    pub(super) heap_type: u32,
    pub(super) entries: Box<[D3D12Descriptor]>,
}

pub(super) struct D3D12Fence {
    pub(super) last_signaled: u64,
}

#[allow(dead_code)]
pub(super) struct D3D12QueryHeap {
    pub(super) query_type: u32,
    pub(super) count: u32,
    pub(super) values: Vec<u64>,
}

#[allow(dead_code)]
pub(super) struct D3D12CommandSignature {
    pub(super) byte_stride: u32,
    pub(super) args: Vec<D3D12DDI_INDIRECT_ARGUMENT_DESC>,
}

pub(super) struct D3D12CommandAllocator {
    pub(super) _list_type: u32,
    pub(super) _queue_flags: u32,
}

pub(super) struct D3D12CommandQueue {
    pub(super) dev: *const D3D12Device,
    pub(super) h_rt_queue: D3D12DDI_HRTCOMMANDQUEUE,
    pub(super) h_kmt_context: HANDLE,
    pub(super) _queue_flags: u32,
}

#[derive(Clone)]
pub(super) enum RecordedCmd {
    SetPipelineState(*mut D3D12PipelineState),
    SetRootSignature {
        is_compute: bool,
        root_sig: *mut D3D12RootSignature,
    },
    SetRootDescriptorTable {
        is_compute: bool,
        param_idx: u32,
        base_gpu_ptr: u64,
    },
    SetRoot32BitConstants {
        is_compute: bool,
        param_idx: u32,
        dest_offset: u32,
        values: Vec<u32>,
    },
    SetRootBufferView {
        is_compute: bool,
        kind: u32, // 2=CBV, 3=SRV, 4=UAV
        param_idx: u32,
        gpu_va: u64,
    },
    IaSetTopology(u32),
    IaSetVertexBuffers {
        start_slot: u32,
        views: Vec<D3D12DDI_VERTEX_BUFFER_VIEW>,
    },
    IaSetIndexBuffer(D3D12DDI_INDEX_BUFFER_VIEW),
    RsSetViewports(Vec<D3D12DDI_VIEWPORT>),
    RsSetScissorRects(Vec<RECT>),
    OmSetRenderTargets {
        rtvs: Vec<D3D12Descriptor>,
        dsv: Option<D3D12Descriptor>,
    },
    OmSetBlendFactor([f32; 4]),
    OmSetStencilRef(u32),
    ClearRenderTargetView {
        desc: D3D12Descriptor,
        rgba: [f32; 4],
        rects: Vec<RECT>,
    },
    ClearDepthStencilView {
        desc: D3D12Descriptor,
        flags: u32,
        depth: f32,
        stencil: u8,
        rects: Vec<RECT>,
    },
    ClearUavUint {
        desc: D3D12Descriptor,
        res_ptr: *mut D3D12Resource,
        values: [u32; 4],
    },
    ClearUavFloat {
        desc: D3D12Descriptor,
        res_ptr: *mut D3D12Resource,
        values: [f32; 4],
    },
    DrawInstanced {
        vertex_count: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    },
    DrawIndexedInstanced {
        index_count: u32,
        instance_count: u32,
        start_index: u32,
        base_vertex: i32,
        start_instance: u32,
    },
    Dispatch {
        x: u32,
        y: u32,
        z: u32,
    },
    ExecuteBundle(*mut D3D12CommandList),
    ExecuteIndirect {
        sig: *mut D3D12CommandSignature,
        max_count: u32,
        arg_res: *mut D3D12Resource,
        arg_offset: u64,
        cnt_res: *mut D3D12Resource,
        cnt_offset: u64,
    },
    CopyBufferRegion {
        dst_res: *mut D3D12Resource,
        dst_offset: u64,
        src_res: *mut D3D12Resource,
        src_offset: u64,
        num_bytes: u64,
    },
    CopyTextureRegion {
        dst_res: *mut D3D12Resource,
        dst_offset: u64,
        dst_is_subres: bool,
        dst_subres: u32,
        dst_pitched: Option<D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT>,
        dst_xyz: [u32; 3],
        src_res: *mut D3D12Resource,
        src_offset: u64,
        src_is_subres: bool,
        src_subres: u32,
        src_pitched: Option<D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT>,
        src_box: Option<D3D12DDI_BOX>,
    },
    ResourceCopy {
        dst_res: *mut D3D12Resource,
        src_res: *mut D3D12Resource,
    },
    ResolveSubresource {
        dst_res: *mut D3D12Resource,
        dst_subres: u32,
        src_res: *mut D3D12Resource,
        src_subres: u32,
        format: u32,
    },
    ResourceBarrier {
        has_uav: bool,
    },
    BeginQuery {
        qh: *mut D3D12QueryHeap,
        query_type: u32,
        index: u32,
    },
    EndQuery {
        qh: *mut D3D12QueryHeap,
        query_type: u32,
        index: u32,
    },
    ResolveQueryData {
        qh: *mut D3D12QueryHeap,
        query_type: u32,
        start: u32,
        count: u32,
        dst_res: *mut D3D12Resource,
        dst_offset: u64,
    },
}

pub(super) struct D3D12CommandList {
    pub(super) dev: *const D3D12Device,
    pub(super) _h_rt_cmdlist: D3D12DDI_HRTCOMMANDLIST,
    pub(super) cmds: Vec<RecordedCmd>,
    pub(super) closed: bool,
}

// ---------------------------------------------------------------------------
// D3D12 Enum -> Gallium / VirGL Conversion Helpers
// ---------------------------------------------------------------------------

pub(super) fn map_d3d12_blend_factor(f: u32) -> PipeBlendFactor {
    match f {
        1 => PipeBlendFactor::Zero,
        2 => PipeBlendFactor::One,
        3 => PipeBlendFactor::SrcColor,
        4 => PipeBlendFactor::InvSrcColor,
        5 => PipeBlendFactor::SrcAlpha,
        6 => PipeBlendFactor::InvSrcAlpha,
        7 => PipeBlendFactor::DstAlpha,
        8 => PipeBlendFactor::InvDstAlpha,
        9 => PipeBlendFactor::DstColor,
        10 => PipeBlendFactor::InvDstColor,
        11 => PipeBlendFactor::SrcAlphaSaturate,
        14 => PipeBlendFactor::ConstColor,
        15 => PipeBlendFactor::InvConstColor,
        16 => PipeBlendFactor::Src1Color,
        17 => PipeBlendFactor::InvSrc1Color,
        18 => PipeBlendFactor::Src1Alpha,
        19 => PipeBlendFactor::InvSrc1Alpha,
        20 => PipeBlendFactor::ConstAlpha,
        21 => PipeBlendFactor::InvConstAlpha,
        _ => PipeBlendFactor::One,
    }
}

pub(super) fn map_d3d12_blend_op(op: u32) -> PipeBlendFunc {
    match op {
        2 => PipeBlendFunc::Subtract,
        3 => PipeBlendFunc::ReverseSubtract,
        4 => PipeBlendFunc::Min,
        5 => PipeBlendFunc::Max,
        _ => PipeBlendFunc::Add,
    }
}

pub(super) fn map_d3d12_compare_func(f: u32) -> PipeCompareFunc {
    match f {
        1 => PipeCompareFunc::Never,
        2 => PipeCompareFunc::Less,
        3 => PipeCompareFunc::Equal,
        4 => PipeCompareFunc::Lequal,
        5 => PipeCompareFunc::Greater,
        6 => PipeCompareFunc::Notequal,
        7 => PipeCompareFunc::Gequal,
        _ => PipeCompareFunc::Always,
    }
}

pub(super) fn map_d3d12_stencil_op(op: u32) -> PipeStencilOp {
    match op {
        2 => PipeStencilOp::Zero,
        3 => PipeStencilOp::Replace,
        4 => PipeStencilOp::Incr,
        5 => PipeStencilOp::Decr,
        6 => PipeStencilOp::Invert,
        7 => PipeStencilOp::IncrWrap,
        8 => PipeStencilOp::DecrWrap,
        _ => PipeStencilOp::Keep,
    }
}

pub(super) fn map_d3d12_tex_wrap(mode: u32) -> PipeTexWrap {
    match mode {
        1 => PipeTexWrap::Repeat,
        2 => PipeTexWrap::MirrorRepeat,
        3 => PipeTexWrap::ClampToEdge,
        4 => PipeTexWrap::ClampToBorder,
        5 => PipeTexWrap::MirrorClampToEdge,
        _ => PipeTexWrap::ClampToEdge,
    }
}

pub(super) fn map_d3d12_sampler_desc(desc: &D3D12DDI_SAMPLER_DESC) -> VirglSamplerState {
    let f = desc.Filter;
    let is_comp = (f & 0x80) != 0;
    let is_aniso = (f & 0x40) != 0;
    let min_linear = is_aniso || ((f >> 4) & 3) != 0;
    let mag_linear = is_aniso || ((f >> 2) & 3) != 0;
    let mip_linear = is_aniso || (f & 3) != 0;
    VirglSamplerState {
        wrap_s: map_d3d12_tex_wrap(desc.AddressU),
        wrap_t: map_d3d12_tex_wrap(desc.AddressV),
        wrap_r: map_d3d12_tex_wrap(desc.AddressW),
        min_img_filter: if min_linear {
            PipeTexFilter::Linear
        } else {
            PipeTexFilter::Nearest
        },
        mag_img_filter: if mag_linear {
            PipeTexFilter::Linear
        } else {
            PipeTexFilter::Nearest
        },
        min_mip_filter: if desc.MaxLOD <= desc.MinLOD {
            PipeTexMipFilter::None
        } else if mip_linear {
            PipeTexMipFilter::Linear
        } else {
            PipeTexMipFilter::Nearest
        },
        compare_mode: is_comp,
        compare_func: map_d3d12_compare_func(desc.ComparisonFunc),
        seamless_cube_map: true,
        max_anisotropy: if is_aniso {
            desc.MaxAnisotropy.clamp(1, 16) as u8
        } else {
            0
        },
        lod_bias: desc.MipLODBias,
        min_lod: desc.MinLOD,
        max_lod: desc.MaxLOD.max(desc.MinLOD),
        border_color: desc.BorderColor,
    }
}

pub(super) fn map_d3d12_topology(topo: u32) -> (PipePrimType, u32) {
    match topo {
        1 => (PipePrimType::Points, 0),
        2 => (PipePrimType::Lines, 0),
        3 => (PipePrimType::LineStrip, 0),
        4 => (PipePrimType::Triangles, 0),
        5 => (PipePrimType::TriangleStrip, 0),
        10 => (PipePrimType::LinesAdjacency, 0),
        11 => (PipePrimType::LineStripAdjacency, 0),
        12 => (PipePrimType::TrianglesAdjacency, 0),
        13 => (PipePrimType::TriangleStripAdjacency, 0),
        33..=64 => (PipePrimType::Patches, topo - 32),
        _ => (PipePrimType::Triangles, 0),
    }
}

pub(super) fn map_d3d12_resource_target(res_type: u32, array_size: u32) -> PipeTextureTarget {
    match res_type {
        D3D12DDI_RT_BUFFER => PipeTextureTarget::Buffer,
        D3D12DDI_RT_TEXTURE1D => {
            if array_size > 1 {
                PipeTextureTarget::Texture1dArray
            } else {
                PipeTextureTarget::Texture1d
            }
        }
        D3D12DDI_RT_TEXTURE3D => PipeTextureTarget::Texture3d,
        _ => {
            if array_size > 1 {
                PipeTextureTarget::Texture2dArray
            } else {
                PipeTextureTarget::Texture2d
            }
        }
    }
}

pub(super) fn compute_resource_total_bytes(desc: &D3D12DDIARG_CREATERESOURCE_0003) -> (u64, u32, u32) {
    if desc.ResourceType == D3D12DDI_RT_BUFFER {
        let w = desc.Width.max(1);
        return (w, w.min(u32::MAX as u64) as u32, w.min(u32::MAX as u64) as u32);
    }
    let mips = (desc.MipLevels as u32).max(1);
    let slices = if desc.ResourceType == D3D12DDI_RT_TEXTURE3D {
        1u32
    } else {
        (desc.DepthOrArraySize as u32).max(1)
    };
    let mut total = 0u64;
    let mut mip0_row = 256u32;
    let mut mip0_slice = 256u32;
    for m in 0..mips {
        let w = ((desc.Width as u32) >> m).max(1);
        let h = (desc.Height >> m).max(1);
        let d = if desc.ResourceType == D3D12DDI_RT_TEXTURE3D {
            ((desc.DepthOrArraySize as u32) >> m).max(1)
        } else {
            1
        };
        let layout = dxgi_format_surface_layout(desc.Format, w, h);
        let rp = if desc.Layout == D3D12DDI_TL_ROW_MAJOR {
            if !desc.pRowMajorLayout.is_null() {
                unsafe { (*desc.pRowMajorLayout).RowPitch.max(layout.row_pitch) }
            } else {
                align_up_u32(layout.row_pitch, 256)
            }
        } else {
            align_up_u32(layout.row_pitch, 256)
        };
        let sp = rp.saturating_mul(layout.num_rows.max(1));
        if m == 0 {
            mip0_row = rp;
            mip0_slice = sp;
        }
        total = total.saturating_add((sp as u64).saturating_mul(d as u64).saturating_mul(slices as u64));
    }
    let samples = desc.SampleDesc.Count.max(1) as u64;
    (total.saturating_mul(samples).max(256), mip0_row, mip0_slice)
}

pub(super) fn decompose_subresource(subres: u32, mip_levels: u32) -> (u32, u32) {
    let mips = mip_levels.max(1);
    (subres % mips, subres / mips)
}

