//! Direct3D 11 WDDM User-Mode Display Driver (UMD) translating D3D11 DDI calls into VirGL 3D.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::size_of;
use std::sync::OnceLock;

/// Fast non-cryptographic integer hasher for `u32` VirGL object handle maps (O(1) lookups).
#[derive(Default)]
pub struct FxU32Hasher(u64);

impl Hasher for FxU32Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

pub type FastU32Map<V> = HashMap<u32, V, BuildHasherDefault<FxU32Hasher>>;

const MAX_RETAINED_PACK_SCRATCH: usize = 1024 * 1024;

#[inline]
fn viewports_bit_eq(a: &VirglViewport, b: &VirglViewport) -> bool {
    a.scale[0].to_bits() == b.scale[0].to_bits()
        && a.scale[1].to_bits() == b.scale[1].to_bits()
        && a.scale[2].to_bits() == b.scale[2].to_bits()
        && a.translate[0].to_bits() == b.translate[0].to_bits()
        && a.translate[1].to_bits() == b.translate[1].to_bits()
        && a.translate[2].to_bits() == b.translate[2].to_bits()
}

use virtio_gpu_proto::format::{
    dxgi_format_surface_layout, fallback_pipe_format_for_dxgi, DxgiFormat, PipeBindFlags,
    PipeBlendFactor, PipeBlendFunc, PipeClearFlags, PipeCompareFunc, PipeCullFace, PipeFormat,
    PipePolygonMode, PipePrimType, PipeShaderType, PipeStencilOp, PipeTexFilter, PipeTexMipFilter,
    PipeTexWrap, PipeTextureTarget,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuBox, VirtioGpuRect};
use virtio_gpu_proto::virgl::{
    virgl_unpack_cmd0, VirglBlendState, VirglBlitInfo, VirglDrawVbo, VirglDsaState, VirglEncoder,
    VirglObjectType, VirglRasterizerState, VirglRtBlendState, VirglSamplerState, VirglScissor,
    VirglShaderBuffer, VirglShaderImage, VirglStencilFace, VirglVertexBuffer, VirglVertexElement,
    VirglViewport, VIRGL_MAX_COLOR_BUFS,
};
use wddm_sys::nt::{
    BOOL, DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, E_NOINTERFACE, HANDLE, HRESULT, PVOID, RECT,
    SIZE_T, S_OK, UINT,
};
use wddm_sys::umd::*;

use crate::dxbc_to_tgsi::{translate_dxbc_to_tgsi_with_sigs, ShaderTranslateError};
use crate::transport::{
    escape_attach_resource, escape_create_context, escape_create_resource_3d,
    escape_create_resource_3d_ex, escape_destroy_context, escape_destroy_resource,
    escape_detach_resource, escape_flush_scanout, escape_poll_fence,
    escape_query_virgl_max_samples, escape_report_umd_diag, escape_report_umd_log,
    escape_submit_3d_dwords, escape_transfer_from_host_3d,
    escape_transfer_from_host_3d_inplace, escape_transfer_to_host_3d,
    escape_transfer_to_host_3d_inplace, escape_wait_fence, D3dkmtTransport, EscapeTransport,
    WddmCallbackTransport,
};

/// UMD Adapter state created in `OpenAdapter10_2`.
pub struct UmdAdapter {
    pub h_rt_adapter: D3D10DDI_HRTADAPTER,
    pub interface_version: u32,
    pub runtime_version: u32,
    pub callbacks: *const D3DDDI_ADAPTERCALLBACKS,
}

const TRANSFER_HDR_BYTES: usize = size_of::<viogpu_abi::ViogpuEscapeTransfer3d>();

/// CPU shadow buffer with a reserved `ViogpuEscapeTransfer3d` prefix header so full-frame
/// `TransferFromHost3d` / `TransferToHost3d` runs zero-copy directly in place without
/// copying 33+ MiB through an intermediate scratch buffer.
#[derive(Default)]
pub struct ShadowBuffer {
    raw: Vec<u8>,
}

impl ShadowBuffer {
    pub fn new() -> Self {
        Self { raw: Vec::new() }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.raw.len() <= TRANSFER_HDR_BYTES
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.raw.len().saturating_sub(TRANSFER_HDR_BYTES)
    }

    pub fn resize_payload(&mut self, payload_len: usize) {
        self.raw.resize(TRANSFER_HDR_BYTES + payload_len, 0);
    }

    /// Allocates payload storage without zero-filling when the caller is about to overwrite
    /// the entire payload immediately (e.g., full-frame 4K `TransferFromHost3d` on first `Map(READ)`).
    pub fn resize_payload_uninit(&mut self, payload_len: usize) {
        let total = TRANSFER_HDR_BYTES + payload_len;
        if self.raw.capacity() < total {
            let extra = total.saturating_sub(self.raw.len());
            self.raw.reserve(extra);
        }
        unsafe {
            self.raw.set_len(total);
        }
    }

    /// Releases CPU shadow backing memory completely (used after uploading GPU-only initial data).
    #[inline]
    pub fn release(&mut self) {
        self.raw = Vec::new();
    }

    #[inline]
    pub fn escape_slice_mut(&mut self, payload_len: usize) -> &mut [u8] {
        let end = (TRANSFER_HDR_BYTES + payload_len).min(self.raw.len());
        &mut self.raw[..end]
    }
}

impl core::ops::Deref for ShadowBuffer {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        if self.raw.len() > TRANSFER_HDR_BYTES {
            &self.raw[TRANSFER_HDR_BYTES..]
        } else {
            &[]
        }
    }
}

impl core::ops::DerefMut for ShadowBuffer {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        if self.raw.len() > TRANSFER_HDR_BYTES {
            &mut self.raw[TRANSFER_HDR_BYTES..]
        } else {
            &mut []
        }
    }
}

/// Per-resource UMD metadata + lazily-allocated CPU shadow backing (for Map/Unmap, UpdateSubresource, Staging readback).
pub struct UmdResource {
    pub host_res_id: u32,
    pub h_rt_res: HANDLE,
    pub km_alloc_handle: D3DKMT_HANDLE,
    pub km_resource_handle: D3DKMT_HANDLE,
    pub kmd_owns_host_res: bool,
    pub gpu_va: u64,
    pub gpu_va_size: u64,
    pub is_resident: bool,
    pub hw_protected: bool,
    /// `true` ONLY for mandatory hardware scanout primaries (Console VirtIO-GPU scanout);
    /// `false` for Flip-Model (`DXGI_DDI_PRIMARY_OPTIONAL`) and RDP (`DXGI_DDI_PRIMARY_INDIRECT`)
    /// swapchains so they always sync rendered pixels back into Windows Aperture Segment 1.
    pub is_scanout_primary: bool,
    pub is_present: bool,
    pub is_shared: bool,
    pub is_opened: bool,
    /// `true` ONLY for surfaces that genuinely need CPU-readable Aperture Segment 1 copies
    /// (`GDI_COMPATIBLE` for `IDXGISurface1::GetDC`, or `CROSS_ADAPTER` for WARP/multi-GPU).
    /// Normal DWM <-> `RdpIdd.dll` (`WUDFHost.exe`) and D2D/XAML <-> DWM shared surfaces share
    /// directly on host VirGL via `host_res_id` without 30+ MiB/frame `glReadPixels` stalls.
    pub needs_aperture_sync: bool,
    pub is_dedicated_vram: bool,
    pub is_cpu_mappable: bool,
    pub aperture_synced_once: bool,
    pub dirty_aperture_full: bool,
    pub dirty_aperture_box: Option<(u32, u32, u32, u32)>,
    pub has_downloaded_once: bool,
    pub dirty_read_full: bool,
    pub dirty_read_box: Option<(u32, u32, u32, u32)>,
    pub dimension: u32,
    pub target: PipeTextureTarget,
    pub raw_dxgi_format: u32,
    pub dxgi_format: DxgiFormat,
    pub pipe_format: PipeFormat,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub nr_samples: u32,
    pub num_rows: u32,
    pub row_pitch: u32,
    pub depth_pitch: u32,
    pub byte_size: usize,
    pub shadow: ShadowBuffer,
    pub mapped_for_write: bool,
    pub mapped_subresource: u32,
    pub subres_shadow: Vec<u8>,
    pub subres_row_pitch: u32,
    pub subres_depth_pitch: u32,
    pub subres_mip_w: u32,
    pub subres_mip_h: u32,
    /// Last bytes uploaded to host GPU for CPU-mappable `PIPE_BUFFER`s (`4 KiB..=1 MiB`).
    /// Enables fast `u64` dirty-range diffing on `Unmap` so updating 256 bytes inside a
    /// 64 KiB-512 KiB dynamic VB/CB/TBO uploads only the modified span instead of the whole buffer.
    pub uploaded_snapshot: Vec<u8>,
    /// Structure byte stride for `D3D11_RESOURCE_MISC_BUFFER_STRUCTURED` buffers (0 otherwise).
    pub byte_stride: u32,
    /// First `(PipeFormat, first_elem, last_elem)` Buffer SRV bound directly to `host_res_id`
    /// (only when `first_elem == 0`, so `glTexBufferRange` always receives byte offset `0`).
    pub primary_tbo_key: Option<(PipeFormat, u32, u32)>,
    /// Mirror host `PIPE_BUFFER` aliases for additional Buffer SRVs on this same buffer with a
    /// different format or any non-zero `FirstElement`.
    /// 1) Upstream `virglrenderer` stores a single `tbo_tex_id` per `vrend_resource` rather than
    ///    per `vrend_sampler_view`, so binding two different-format views on one buffer would
    ///    overwrite the first view's `GL_TEXTURE_BUFFER` internalformat.
    /// 2) OpenGL `glTexBufferRange` requires `offset` to be aligned to
    ///    `GL_TEXTURE_BUFFER_OFFSET_ALIGNMENT` (4..256 B depending on host GPU); passing an
    ///    unaligned `first_elem * bpe` (e.g. `R8_UINT` `FirstElement=1..3`, `R16_SINT` `FirstElement=1`)
    ///    causes `virglrenderer` to set `ctx->in_error = true` and permanently freeze the context.
    ///    Range-slicing any `first_elem > 0` view into an alias starting at byte offset `0` keeps
    ///    `glTexBufferRange`'s host offset unconditionally `0`.
    pub tbo_alias_res: Vec<TboAlias>,
}

/// Host `PIPE_BUFFER` mirror backing a Buffer SRV starting at `src_byte_offset` of length `byte_len`.
#[derive(Debug, Clone, Copy)]
pub struct TboAlias {
    pub key: (PipeFormat, u32, u32),
    pub host_res_id: u32,
    pub src_byte_offset: u32,
    pub byte_len: u32,
    pub ref_count: u32,
}

/// Metadata retained for each RenderTargetView so `RotateResourceIdentities` can cleanly
/// rebind VirGL `Surface` objects to rotated swapchain backing `host_res_id`s.
#[derive(Debug, Clone, Copy)]
pub struct RtvMeta {
    pub res_ptr: *mut UmdResource,
    pub pipe_format: PipeFormat,
    pub level: u32,
    pub first_layer: u16,
    pub last_layer: u16,
}

/// Metadata retained for each DepthStencilView so `ClearView` clamps rects accurately and
/// `RotateResourceIdentities` / `DestroyResource` can rebind/unbind cleanly.
#[derive(Debug, Clone, Copy)]
pub struct DsvMeta {
    pub res_ptr: *mut UmdResource,
    pub pipe_format: PipeFormat,
    pub level: u32,
    pub first_layer: u16,
    pub last_layer: u16,
}

/// Metadata retained for each ShaderResourceView to support GPU `GenerateMips`,
/// `RotateResourceIdentities` rebinding, and `TboAlias` refcounted destruction.
#[derive(Debug, Clone, Copy)]
pub struct SrvMeta {
    pub res_ptr: *mut UmdResource,
    pub host_res_id: u32,
    /// Non-zero when this SRV holds a reference on a `TboAlias` host buffer in `res_ptr`.
    pub tbo_alias_res_id: u32,
    pub target: PipeTextureTarget,
    pub pipe_format: PipeFormat,
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub first_level: u8,
    pub last_level: u8,
    pub first_layer: u32,
    pub last_layer: u32,
    pub swizzle: [u8; 4],
}

/// Metadata retained for each UnorderedAccessView (Buffer SSBO or Texture Image UAV).
#[derive(Debug, Clone, Copy)]
pub struct UavMeta {
    pub res_ptr: *mut UmdResource,
    pub host_res_id: u32,
    pub pipe_format: PipeFormat,
    pub is_buffer: bool,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_slice: u32,
    pub first_layer: u32,
    pub last_layer: u32,
    pub first_byte: u32,
    pub byte_len: u32,
}

/// Metadata retained for each D3D11 Query object (`Event`, `Occlusion`, `Timestamp`, etc.)
/// so `QueryGetData` polls non-blockingly via `PollFence` and respects `DO_NOT_FLUSH`.
#[derive(Debug, Clone, Copy)]
pub struct QueryMeta {
    pub query_type: u32,
    pub submitted_fence: u64,
    pub needs_flush: bool,
}

impl UmdResource {
    /// Returns `true` when this `DXGI_FORMAT_A8_UNORM` texture is backed by `GL_RGBA8`
    /// (`PipeFormat::R8G8B8A8Unorm`) on the VirGL host so RTV draws, blending, color masks,
    /// and clears target a real alpha channel while CPU layouts remain 1-BPP `A8_UNORM`.
    #[inline]
    fn is_emulated_a8(&self) -> bool {
        self.raw_dxgi_format == DxgiFormat::A8Unorm as u32
            && self.pipe_format == PipeFormat::R8G8B8A8Unorm
            && self.target != PipeTextureTarget::Buffer
    }

    /// Returns `true` when this 1-bit monochrome `DXGI_FORMAT_R1_UNORM` (66) texture is backed
    /// by 8-bit `PipeFormat::R8Unorm` on the VirGL host (DirectWrite/LogonUI monochrome masks).
    #[inline]
    fn is_emulated_r1(&self) -> bool {
        self.raw_dxgi_format == 66
            && self.pipe_format == PipeFormat::R8Unorm
            && self.target != PipeTextureTarget::Buffer
    }

    /// Ensures the CPU shadow buffer is allocated before CPU reads/writes (`Map` / `UpdateSubresourceUP`).
    fn ensure_shadow(&mut self) {
        if self.shadow.is_empty() {
            let cap = self.byte_size.clamp(16, 128 * 1024 * 1024);
            self.shadow.resize_payload(cap);
        }
    }

    /// Allocates CPU shadow storage without a redundant 33+ MiB zero-fill right before a full-surface
    /// GPU readback (`Map(READ)`). Any trailing padding bytes beyond `byte_size` are zeroed.
    fn ensure_shadow_for_full_read(&mut self) -> bool {
        if self.shadow.is_empty() {
            let cap = self.byte_size.clamp(16, 128 * 1024 * 1024);
            self.shadow.resize_payload_uninit(cap);
            if self.byte_size < cap {
                self.shadow[self.byte_size..cap].fill(0);
            }
            return true;
        }
        false
    }

    #[inline]
    fn mark_dirty_read_full(&mut self) {
        self.dirty_read_full = true;
        self.dirty_read_box = None;
    }

    #[inline]
    fn mark_dirty_read_rect(&mut self, x: u32, y: u32, w: u32, h: u32) {
        if self.dirty_read_full {
            return;
        }
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.dirty_read_box = match self.dirty_read_box {
            Some((ax0, ay0, ax1, ay1)) => Some((ax0.min(x0), ay0.min(y0), ax1.max(x1), ay1.max(y1))),
            None => Some((x0, y0, x1, y1)),
        };
    }

    #[inline]
    fn mark_dirty_aperture_full(&mut self) {
        self.dirty_aperture_full = true;
        self.dirty_aperture_box = None;
    }

    #[inline]
    fn mark_dirty_aperture_rect(&mut self, x: u32, y: u32, w: u32, h: u32) {
        if self.dirty_aperture_full {
            return;
        }
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.dirty_aperture_box = match self.dirty_aperture_box {
            Some((ax0, ay0, ax1, ay1)) => Some((ax0.min(x0), ay0.min(y0), ax1.max(x1), ay1.max(y1))),
            None => Some((x0, y0, x1, y1)),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputLayoutMeta {
    /// True when host VirGL VBO binding indices are remapped away from logical D3D11
    /// `InputSlot`s to work around `virglrenderer`'s `glVertexBindingDivisor(i, ...)` bug.
    pub needs_vbo_remap: bool,
    /// Number of host VirGL VBO binding slots (`0..=32`) to emit when `needs_vbo_remap` is true.
    pub host_vbo_count: u8,
    /// Maps each host VirGL VBO binding index `0..host_vbo_count` to a logical D3D11 `InputSlot`
    /// (`0..16`), or `0xFF` when that binding index is unused.
    pub host_to_d3d_slot: [u8; 32],
}

impl InputLayoutMeta {
    const fn identity() -> Self {
        Self {
            needs_vbo_remap: false,
            host_vbo_count: 0,
            host_to_d3d_slot: [0xFF; 32],
        }
    }
}

/// Works around an upstream `virglrenderer` bug in `vrend_bind_vertex_elements_state`
/// (`feat_gles31_vertex_attrib_binding` path): virglrenderer calls
/// `glVertexBindingDivisor(i, ve[i].instance_divisor)` with the attribute index `i` instead of
/// `ve[i].vertex_buffer_index`. When an instanced D3D11 InputLayout places multiple per-vertex
/// attributes in slot 0 (`i = 0, 1, 2`, divisor `0`) and per-instance attributes in slot 1
/// (`i = 3..8`, divisor `1`) — as Direct2D's large-glyph vector renderer does — iteration `i = 1`
/// overwrites binding 1's divisor to `0`, advancing per-instance attributes per-vertex.
///
/// Assigning each distinct `(d3d_slot, instance_divisor)` group to the first populated attribute
/// index `b` in that group makes the layout simultaneously valid on current buggy `virglrenderer`,
/// future fixed `virglrenderer`, and legacy non-VAB `virglrenderer`.
fn build_input_layout_vbo_remap(
    elements: &mut [VirglVertexElement],
    populated: &[bool],
) -> InputLayoutMeta {
    let mut any_instanced = false;
    for (i, el) in elements.iter().enumerate() {
        if populated[i] && el.instance_divisor != 0 {
            any_instanced = true;
            break;
        }
    }
    if !any_instanced {
        return InputLayoutMeta::identity();
    }

    let mut groups: [(u32, u32, u32); 32] = [(0, 0, 0); 32];
    let mut group_count = 0usize;
    let mut host_to_d3d_slot = [0xFFu8; 32];
    let mut host_vbo_count = 0u8;

    for (i, el) in elements.iter_mut().enumerate() {
        if !populated[i] {
            // Isolate unpopulated gap attributes on their own unused binding index so neither
            // buggy nor fixed `virglrenderer` can clobber a populated binding's divisor.
            el.vertex_buffer_index = i as u32;
            continue;
        }
        let d3d_slot = el.vertex_buffer_index;
        let divisor = el.instance_divisor;
        let mut assigned_binding = None;
        for &(gs, gd, gb) in &groups[..group_count] {
            if gs == d3d_slot && gd == divisor {
                assigned_binding = Some(gb);
                break;
            }
        }
        let host_binding = match assigned_binding {
            Some(b) => b,
            None => {
                let b = i as u32;
                if group_count < groups.len() {
                    groups[group_count] = (d3d_slot, divisor, b);
                    group_count += 1;
                }
                if (b as usize) < host_to_d3d_slot.len() {
                    host_to_d3d_slot[b as usize] = d3d_slot.min(15) as u8;
                    host_vbo_count = host_vbo_count.max((b + 1) as u8);
                }
                b
            }
        };
        el.vertex_buffer_index = host_binding;
    }

    InputLayoutMeta {
        needs_vbo_remap: true,
        host_vbo_count,
        host_to_d3d_slot,
    }
}

/// D3D11 / WDDM 2.0 Device context translating D3D11.0/11.1+/DXGI 1.4 commands into VirGL 3D.
pub struct UmdDevice {
    pub transport: Box<dyn EscapeTransport>,
    pub interface_version: u32,
    pub build_version: u32,
    pub h_rt_device: HANDLE,
    pub h_rt_core_layer: D3D10DDI_HRTCORELAYER,
    pub pfn_set_error_cb: Option<unsafe extern "system" fn(D3D10DDI_HRTCORELAYER, HRESULT)>,
    pub kt_callbacks: *const D3DDDI_DEVICECALLBACKS,
    pub dxgi_callbacks: *const DXGI_DDI_BASE_CALLBACKS,
    pub h_kmt_context: HANDLE,
    pub h_paging_queue: D3DKMT_HANDLE,
    pub h_paging_sync_object: D3DKMT_HANDLE,
    pub paging_fence_va: *const u64,
    /// Highest `PagingFenceValue` returned by `pfnMapGpuVirtualAddressCb` / `pfnMakeResidentCb` /
    /// `pfnReclaimAllocations2Cb` that `h_kmt_context` must wait on before `pfnSubmitCommandCb`.
    pub pending_paging_fence: u64,
    pub waited_paging_fence: u64,
    /// Dedicated 4 KiB WDDM 2.0 command buffer allocation mapped into GPU VA space so
    /// `pfnSubmitCommandCb` submits real non-zero GPU virtual command packets to `VidSch`.
    pub cmd_buf_alloc: D3DKMT_HANDLE,
    pub cmd_buf_gpu_va: u64,
    pub ctx_id: u32,
    pub sub_ctx_id: u32,
    /// Host VirGL `max_samples` cap (`1`, `2`, `4`, or `8`), queried once at device creation.
    pub host_max_samples: u32,
    pub encoder: VirglEncoder,
    /// Reusable DWORD buffer swapped with `encoder` in `flush()` for zero-copy submission.
    pub flush_scratch: Vec<u32>,
    /// Reusable staging buffer for strided texture uploads/downloads (trimmed if > 1 MiB).
    pub pack_scratch: Vec<u8>,
    pub next_obj_handle: u32,
    pub current_topology: PipePrimType,
    pub current_vertices_per_patch: u32,
    pub current_index_size: u32,
    pub bound_ib_res: u32,
    pub bound_ib_base_offset: u32,
    pub bound_ib_effective_offset: u32,
    pub ib_bound_once: bool,
    pub active_rtv_handles: Vec<u32>,
    pub active_dsv_handle: u32,
    pub fb_state_bound: bool,
    pub active_rtv_ptrs: [*mut UmdResource; 8],
    pub active_rtv_ptr_count: usize,
    pub active_rtvs_dirty_marked: bool,
    pub active_scissors: [VirglScissor; 16],
    pub active_scissor_count: usize,
    pub bound_viewports: [VirglViewport; 16],
    pub bound_vp_count: usize,
    pub bound_blend_handle: u32,
    pub bound_blend_color_bits: [u32; 4],
    pub bound_blend_color_valid: bool,
    pub bound_sample_mask: u32,
    pub bound_rs_handle: u32,
    /// Actual VirGL rasterizer handle currently bound on the host (may differ from
    /// `bound_rs_handle` when the active VS/DS/GS enables `SV_ClipDistance` planes).
    pub emitted_rs_handle: u32,
    pub bound_dsa_handle: u32,
    pub bound_stencil_ref: u8,
    pub bound_stencil_ref_valid: bool,
    pub bound_input_layout: u32,
    pub bound_vbs: [VirglVertexBuffer; 16],
    pub bound_vb_count: usize,
    /// Last VBO binding table emitted to VirGL (`0..emitted_vb_count`), supporting up to 32
    /// remapped host bindings for instanced InputLayouts.
    pub emitted_vbs: [VirglVertexBuffer; 32],
    pub emitted_vb_count: usize,
    pub vbs_dirty: bool,
    pub input_layouts: FastU32Map<InputLayoutMeta>,
    pub active_shaders: [u32; 6],
    pub bound_ubs: [[(u32, u32, u32); 16]; 6],
    /// Logical D3D11 SRV bindings (`t0..t31`) per shader stage.
    pub bound_srvs: [[u32; 32]; 6],
    /// Last SRV table emitted to VirGL (`0..emitted_srv_counts[stage]`).
    /// Tracked separately because `virglrenderer`'s `vrend_set_num_sampler_views` unbinds
    /// every slot `>= start_slot + num_views`.
    pub emitted_srvs: [[u32; 32]; 6],
    pub emitted_srv_counts: [usize; 6],
    pub bound_samplers: [[u32; 16]; 6],
    /// Last sampler-state table emitted to VirGL (`0..emitted_sampler_counts[stage]`).
    pub emitted_samplers: [[u32; 16]; 6],
    pub emitted_sampler_counts: [usize; 6],
    pub samplers_dirty: [bool; 6],
    pub shader_sampler_pairs: FastU32Map<Vec<(u32, u32)>>,
    /// Bitmask of enabled `SV_ClipDistance` planes (`0..8`) per pre-rasterizer shader handle.
    pub shader_clip_masks: FastU32Map<u8>,
    /// Compute shader fixed workgroup size (`[x, y, z]`) per compute shader handle.
    pub shader_cs_block_sizes: FastU32Map<[u32; 3]>,
    pub marker_mode: u32,
    pub hw_protection_enabled: bool,
    pub shaders: FastU32Map<PipeShaderType>,
    pub surfaces: FastU32Map<u32>, // surface_handle -> host_res_id
    pub rtv_resources: FastU32Map<*mut UmdResource>, // rtv_handle -> UmdResource
    pub rtv_metas: FastU32Map<RtvMeta>, // rtv_handle -> RtvMeta (for RotateResourceIdentities)
    pub dsv_metas: FastU32Map<DsvMeta>, // dsv_handle -> DsvMeta
    /// Shared/present Aperture resources rendered or copied to since the last Aperture sync
    /// so `Flush` (`IDXGIKeyedMutex::ReleaseSync` / DComp / WARP / RDP) sees live VirGL pixels.
    pub dirty_aperture_resources: Vec<*mut UmdResource>,
    pub srv_metas: FastU32Map<SrvMeta>,
    pub uav_metas: FastU32Map<UavMeta>,
    /// Currently bound host UAV buffer/image resource IDs per stage (slots 0..16) so unbinds
    /// and resource destruction always emit explicit host unbinds.
    pub bound_uav_bufs: [[u32; 16]; 6],
    pub bound_uav_imgs: [[u32; 16]; 6],
    pub queries: FastU32Map<QueryMeta>,
    pub resources: Vec<u32>,
    pub last_submitted_fence: u64,
    /// Throttled telemetry bitmask already sent to KMD for this device (zero hot-path overhead).
    pub reported_diag_flags: u32,
    pub reported_diag_err: u32,
    pub default_blend_handle: u32,
    pub default_rs_handle: u32,
    pub scissor_rs_handle: u32,
    pub default_dsa_handle: u32,
    /// Tracks whether each created VirGL rasterizer state enables `GL_SCISSOR_TEST`, so
    /// `ClearRenderTargetView` / `ClearDepthStencilView` always ignore scissor while
    /// `ClearView(pRects)` always enables scissor (matching `vrend_clear`).
    pub rs_scissor_enabled: FastU32Map<bool>,
    /// Original `VirglRasterizerState` per logical rasterizer handle (used to synthesize
    /// `clip_plane_enable` variants when a VS/DS/GS writes `SV_ClipDistance`).
    pub rs_states: FastU32Map<VirglRasterizerState>,
    /// Cached `(base_rs_handle, clip_mask, variant_handle)` VirGL rasterizer objects.
    pub rs_clip_variants: Vec<(u32, u8, u32)>,
    pub last_vp_wh: (u32, u32),
    pub diag_log_lines: u32,
    /// Ping-pong host staging `PIPE_BUFFER` resources (`UPLOAD_RING_HALF_BYTES` each) used to
    /// upload dynamic/default buffers via `RESOURCE_COPY_REGION` (`glCopyBufferSubData`) so
    /// `virglrenderer`'s `GL_MAP_UNSYNCHRONIZED_BIT` never races with in-flight draws.
    pub upload_rings: [u32; 2],
    pub upload_ring_fences: [u64; 2],
    pub upload_ring_active: usize,
    pub upload_ring_cursor: u32,
}

impl UmdDevice {
    /// Creates a new D3D11-over-VirGL UMD device backed by any `EscapeTransport`.
    pub fn new(mut transport: Box<dyn EscapeTransport>) -> Result<Self, viogpu_abi::ViogpuStatus> {
        let ctx_id = escape_create_context(transport.as_mut(), capset::VIRGL2, "viogpu3d-d3d11")?;
        let host_max_samples = escape_query_virgl_max_samples(transport.as_mut());
        let mut encoder = VirglEncoder::with_capacity(1024);
        encoder.create_sub_ctx(1);
        encoder.set_sub_ctx(1);
        encoder.set_sample_mask(0xFFFF_FFFF);
        // Create and bind canonical D3D11 default Blend / Rasterizer / DSA objects (handles 1..4)
        // so Draws using D3D11 default state (or `OMSetBlendState(NULL)` / `RSSetState(NULL)`)
        // never inherit virglrenderer's zeroed `colormask=0` or stale `GL_SCISSOR_TEST`/`GL_CULL_FACE`.
        // Handle 4 is a dedicated scissor-enabled RS used by `ClearView(pRects)`.
        let default_blend_handle = 1u32;
        let default_rs_handle = 2u32;
        let default_dsa_handle = 3u32;
        let scissor_rs_handle = 4u32;
        let scissor_rs = VirglRasterizerState {
            scissor: true,
            ..VirglRasterizerState::default()
        };
        encoder.create_blend(default_blend_handle, &VirglBlendState::default());
        encoder.create_rasterizer(default_rs_handle, &VirglRasterizerState::default());
        encoder.create_dsa(default_dsa_handle, &VirglDsaState::default());
        encoder.create_rasterizer(scissor_rs_handle, &scissor_rs);
        encoder.bind_object(VirglObjectType::Blend, default_blend_handle);
        encoder.bind_object(VirglObjectType::Rasterizer, default_rs_handle);
        encoder.bind_object(VirglObjectType::Dsa, default_dsa_handle);
        let mut rs_scissor_enabled = FastU32Map::default();
        rs_scissor_enabled.insert(default_rs_handle, false);
        rs_scissor_enabled.insert(scissor_rs_handle, true);
        let mut rs_states = FastU32Map::default();
        rs_states.insert(default_rs_handle, VirglRasterizerState::default());
        rs_states.insert(scissor_rs_handle, scissor_rs);
        Ok(Self {
            transport,
            interface_version: D3D11_0_DDI_INTERFACE_VERSION,
            build_version: D3D11_0_DDI_BUILD_VERSION,
            h_rt_device: core::ptr::null_mut(),
            h_rt_core_layer: D3D10DDI_HRTCORELAYER {
                handle: core::ptr::null_mut(),
            },
            pfn_set_error_cb: None,
            kt_callbacks: core::ptr::null(),
            dxgi_callbacks: core::ptr::null(),
            h_kmt_context: core::ptr::null_mut(),
            h_paging_queue: 0,
            h_paging_sync_object: 0,
            paging_fence_va: core::ptr::null(),
            pending_paging_fence: 0,
            waited_paging_fence: 0,
            cmd_buf_alloc: 0,
            cmd_buf_gpu_va: 0,
            ctx_id,
            sub_ctx_id: 1,
            host_max_samples,
            encoder,
            flush_scratch: Vec::with_capacity(1024),
            pack_scratch: Vec::new(),
            next_obj_handle: 5,
            current_topology: PipePrimType::Triangles,
            current_vertices_per_patch: 0,
            current_index_size: 4,
            bound_ib_res: 0,
            bound_ib_base_offset: 0,
            bound_ib_effective_offset: 0,
            ib_bound_once: false,
            active_rtv_handles: Vec::with_capacity(8),
            active_dsv_handle: 0,
            fb_state_bound: false,
            active_rtv_ptrs: [core::ptr::null_mut(); 8],
            active_rtv_ptr_count: 0,
            active_rtvs_dirty_marked: false,
            active_scissors: [VirglScissor {
                minx: 0,
                miny: 0,
                maxx: 0,
                maxy: 0,
            }; 16],
            active_scissor_count: 0,
            bound_viewports: [VirglViewport {
                scale: [0.0; 3],
                translate: [0.0; 3],
            }; 16],
            bound_vp_count: 0,
            bound_blend_handle: default_blend_handle,
            bound_blend_color_bits: [0; 4],
            bound_blend_color_valid: false,
            bound_sample_mask: 0xFFFF_FFFF,
            bound_rs_handle: default_rs_handle,
            emitted_rs_handle: default_rs_handle,
            bound_dsa_handle: default_dsa_handle,
            bound_stencil_ref: 0,
            bound_stencil_ref_valid: false,
            bound_input_layout: 0,
            bound_vbs: [VirglVertexBuffer {
                stride: 0,
                offset: 0,
                res_handle: 0,
            }; 16],
            bound_vb_count: 0,
            emitted_vbs: [VirglVertexBuffer {
                stride: 0,
                offset: 0,
                res_handle: 0,
            }; 32],
            emitted_vb_count: 0,
            vbs_dirty: false,
            input_layouts: FastU32Map::default(),
            active_shaders: [0; 6],
            bound_ubs: [[(0, 0, 0); 16]; 6],
            bound_srvs: [[0; 32]; 6],
            emitted_srvs: [[0; 32]; 6],
            emitted_srv_counts: [0; 6],
            bound_samplers: [[0; 16]; 6],
            emitted_samplers: [[0; 16]; 6],
            emitted_sampler_counts: [0; 6],
            samplers_dirty: [false; 6],
            shader_sampler_pairs: FastU32Map::default(),
            shader_clip_masks: FastU32Map::default(),
            shader_cs_block_sizes: FastU32Map::default(),
            marker_mode: 0,
            hw_protection_enabled: false,
            shaders: FastU32Map::default(),
            surfaces: FastU32Map::default(),
            rtv_resources: FastU32Map::default(),
            rtv_metas: FastU32Map::default(),
            dsv_metas: FastU32Map::default(),
            dirty_aperture_resources: Vec::new(),
            srv_metas: FastU32Map::default(),
            uav_metas: FastU32Map::default(),
            bound_uav_bufs: [[0; 16]; 6],
            bound_uav_imgs: [[0; 16]; 6],
            queries: FastU32Map::default(),
            resources: Vec::new(),
            last_submitted_fence: 0,
            reported_diag_flags: 0,
            reported_diag_err: 0,
            default_blend_handle,
            default_rs_handle,
            scissor_rs_handle,
            default_dsa_handle,
            rs_scissor_enabled,
            rs_states,
            rs_clip_variants: Vec::new(),
            last_vp_wh: (0, 0),
            diag_log_lines: 0,
            upload_rings: [0, 0],
            upload_ring_fences: [0, 0],
            upload_ring_active: 0,
            upload_ring_cursor: 0,
        })
    }

    /// Lazily allocates one half (`UPLOAD_RING_HALF_BYTES`) of the ping-pong staging buffer ring.
    fn ensure_upload_ring(&mut self, half: usize) -> u32 {
        if self.upload_rings[half] != 0 {
            return self.upload_rings[half];
        }
        match escape_create_resource_3d(
            self.transport.as_mut(),
            self.ctx_id,
            PipeTextureTarget::Buffer as u32,
            PipeFormat::R8Unorm as u32,
            PipeBindFlags::VERTEX_BUFFER,
            UPLOAD_RING_HALF_BYTES,
            1,
            1,
        ) {
            Ok(id) if id != 0 => {
                self.upload_rings[half] = id;
                id
            }
            _ => 0,
        }
    }

    /// Appends a bounded high-signal trace line to KMD `DiagLog` (at most 24 lines per device).
    #[inline]
    pub fn log_trace(&mut self, msg: &str) {
        if self.diag_log_lines >= 24 {
            return;
        }
        self.diag_log_lines += 1;
        let _ = escape_report_umd_log(self.transport.as_mut(), msg);
    }

    /// Sends lightweight UMD runtime diagnostics to KMD only when a new flag bit or error appears.
    #[inline]
    pub fn report_diag(&mut self, flags: u32, err: u32, event_kind: u32) {
        if (flags & !self.reported_diag_flags) == 0
            && (err == 0 || err == self.reported_diag_err)
            && self.reported_diag_flags != 0
        {
            return;
        }
        self.report_diag_slow(flags, err, event_kind);
    }

    #[cold]
    #[inline(never)]
    fn report_diag_slow(&mut self, flags: u32, err: u32, event_kind: u32) {
        let (proc_flag, proc_tag) = current_process_diag_info();
        let all_flags = flags | proc_flag;
        let is_new_flag = (all_flags & !self.reported_diag_flags) != 0;
        let is_new_err = err != 0 && err != self.reported_diag_err;
        if !is_new_flag && !is_new_err {
            return;
        }
        self.reported_diag_flags |= all_flags;
        if err != 0 {
            self.reported_diag_err = err;
        }
        let _ = escape_report_umd_diag(
            self.transport.as_mut(),
            all_flags,
            err,
            proc_tag,
            event_kind,
        );
    }

    #[inline]
    fn trim_pack_scratch(&mut self) {
        if self.pack_scratch.capacity() > MAX_RETAINED_PACK_SCRATCH {
            self.pack_scratch.clear();
            self.pack_scratch.shrink_to_fit();
        }
    }

    pub fn alloc_handle(&mut self) -> u32 {
        let h = self.next_obj_handle;
        self.next_obj_handle += 1;
        h
    }

    /// Creates a 3D GPU buffer (vertex / index / constant buffer) and uploads optional initial bytes.
    pub fn create_buffer(
        &mut self,
        byte_width: u32,
        bind_flags: u32,
        initial_data: Option<&[u8]>,
    ) -> Result<u32, viogpu_abi::ViogpuStatus> {
        let res_id = escape_create_resource_3d(
            self.transport.as_mut(),
            self.ctx_id,
            PipeTextureTarget::Buffer as u32,
            PipeFormat::R8Unorm as u32,
            bind_flags,
            byte_width,
            1,
            1,
        )?;
        self.resources.push(res_id);
        if let Some(bytes) = initial_data {
            self.encoder.resource_inline_write(
                res_id,
                0,
                0,
                bytes.len() as u32,
                0,
                0,
                0,
                0,
                bytes.len() as u32,
                1,
                1,
                bytes,
            );
        }
        Ok(res_id)
    }

    /// Creates a 2D GPU texture (render target, depth-stencil, or shader resource).
    pub fn create_texture_2d(
        &mut self,
        width: u32,
        height: u32,
        dxgi_format: DxgiFormat,
        bind_flags: u32,
    ) -> Result<u32, viogpu_abi::ViogpuStatus> {
        let pipe_fmt = dxgi_format.to_pipe_format();
        let res_id = escape_create_resource_3d(
            self.transport.as_mut(),
            self.ctx_id,
            PipeTextureTarget::Texture2d as u32,
            pipe_fmt as u32,
            bind_flags,
            width,
            height,
            1,
        )?;
        self.resources.push(res_id);
        Ok(res_id)
    }

    /// Creates a VirGL surface object (D3D11 RTV / DSV) for a texture resource.
    pub fn create_render_target_view(&mut self, res_id: u32, format: DxgiFormat) -> u32 {
        let handle = self.alloc_handle();
        let pipe_fmt = match format.to_pipe_format() {
            PipeFormat::None => PipeFormat::B8G8R8A8Unorm,
            f => f,
        };
        self.encoder
            .create_surface(handle, res_id, pipe_fmt, 0, 0, 0);
        self.surfaces.insert(handle, res_id);
        handle
    }

    /// Translates a DXBC SM4/SM5 shader blob (or raw SM4/SM5 token bytes) to Gallium TGSI and encodes `VIRGL_OBJECT_SHADER`.
    pub fn create_shader_from_dxbc(&mut self, dxbc: &[u8]) -> Result<u32, ShaderTranslateError> {
        self.create_shader_from_dxbc_with_sigs(dxbc, &[])
    }

    /// Translates a DXBC or raw SM4/SM5 shader token stream with optional DDI input signature
    /// `(register, D3D10_SB_NAME)` metadata (essential for Hull/Geometry shaders whose input
    /// system-value semantics like `SV_Position`/`SV_ClipDistance` live in the DDI signature).
    pub fn create_shader_from_dxbc_with_sigs(
        &mut self,
        dxbc: &[u8],
        input_sys_values: &[(u32, u32)],
    ) -> Result<u32, ShaderTranslateError> {
        let translated = translate_dxbc_to_tgsi_with_sigs(dxbc, input_sys_values)?;
        let handle = self.alloc_handle();
        self.encoder.create_shader_with_local_mem(
            handle,
            translated.stage,
            &translated.tgsi_text,
            translated.num_tokens,
            translated.req_local_mem,
        );
        self.shaders.insert(handle, translated.stage);
        if !translated.sampler_pairs.is_empty() {
            self.shader_sampler_pairs
                .insert(handle, translated.sampler_pairs);
        }
        if translated.clip_dist_mask != 0 {
            self.shader_clip_masks
                .insert(handle, translated.clip_dist_mask);
        }
        if translated.stage == PipeShaderType::Compute {
            self.shader_cs_block_sizes
                .insert(handle, translated.cs_block_size);
        }
        self.maybe_auto_flush();
        Ok(handle)
    }

    /// Automatically flushes `self.encoder` once it reaches 48 KiB (fitting comfortably inside
    /// KMD's 68 KiB pooled DMA command buffers and Mesa VirGL's 64 KiB submit discipline) so
    /// large shader / setup bursts never exceed `VIOGPU_MAX_INLINE_SUBMIT_BYTES`.
    #[inline]
    pub fn maybe_auto_flush(&mut self) {
        const AUTO_FLUSH_BYTES: usize = 48 * 1024;
        if self.ctx_id != 0 && self.encoder.len_bytes() >= AUTO_FLUSH_BYTES {
            let _ = self.flush();
        }
    }

    /// Creates a VirGL blend state object.
    pub fn create_blend_state(&mut self, state: &VirglBlendState) -> u32 {
        let handle = self.alloc_handle();
        self.encoder.create_blend(handle, state);
        handle
    }

    /// Creates a VirGL rasterizer state object.
    pub fn create_rasterizer_state(&mut self, state: &VirglRasterizerState) -> u32 {
        let handle = self.alloc_handle();
        self.encoder.create_rasterizer(handle, state);
        self.rs_scissor_enabled.insert(handle, state.scissor);
        self.rs_states.insert(handle, *state);
        handle
    }

    #[inline]
    fn bound_rs_has_scissor(&self) -> bool {
        self.rs_scissor_enabled
            .get(&self.bound_rs_handle)
            .copied()
            .unwrap_or(false)
    }

    /// Creates a VirGL depth-stencil-alpha state object.
    pub fn create_depth_stencil_state(&mut self, state: &VirglDsaState) -> u32 {
        let handle = self.alloc_handle();
        self.encoder.create_dsa(handle, state);
        handle
    }

    /// Creates a VirGL vertex input layout object.
    pub fn create_input_layout(&mut self, elements: &[VirglVertexElement]) -> u32 {
        let handle = self.alloc_handle();
        self.encoder.create_vertex_elements(handle, elements);
        handle
    }

    pub fn bind_pipeline_states(
        &mut self,
        blend: u32,
        rasterizer: u32,
        dsa: u32,
        input_layout: u32,
        vs: u32,
        ps: u32,
    ) {
        self.bound_blend_handle = blend;
        self.bound_rs_handle = rasterizer;
        self.emitted_rs_handle = rasterizer;
        self.bound_dsa_handle = dsa;
        if self.bound_input_layout != input_layout {
            self.bound_input_layout = input_layout;
            self.vbs_dirty = true;
        }
        self.active_shaders[0] = vs;
        self.active_shaders[1] = ps;
        self.samplers_dirty[0] = true;
        self.samplers_dirty[1] = true;
        self.encoder.bind_object(VirglObjectType::Blend, blend);
        self.encoder
            .bind_object(VirglObjectType::Rasterizer, rasterizer);
        self.encoder.bind_object(VirglObjectType::Dsa, dsa);
        self.encoder
            .bind_object(VirglObjectType::VertexElements, input_layout);
        self.encoder.bind_shader(vs, PipeShaderType::Vertex);
        self.encoder.bind_shader(ps, PipeShaderType::Fragment);
    }

    pub fn set_render_targets(&mut self, rtv_handles: &[u32], dsv_handle: u32) {
        // Strip trailing NULL (0) render target handles before encoding `SET_FRAMEBUFFER_STATE`.
        // Upstream `virglrenderer`'s `vrend_set_framebuffer_state` raises
        // `VIRGL_ERROR_CTX_ILLEGAL_SURFACE` (permanently setting `ctx->in_error = true`!) if
        // `nr_cbufs > 0` yet every `surf_handle[i] == 0` (e.g., D3D11 `OMSetRenderTargets(1, [NULL], NULL)`).
        let mut trimmed_len = rtv_handles.len().min(8);
        while trimmed_len > 0 && rtv_handles[trimmed_len - 1] == 0 {
            trimmed_len -= 1;
        }
        let effective = &rtv_handles[..trimmed_len];
        if self.fb_state_bound
            && self.active_dsv_handle == dsv_handle
            && self.active_rtv_handles.as_slice() == effective
        {
            return;
        }
        self.fb_state_bound = true;
        self.active_rtv_handles.clear();
        self.active_rtv_handles.extend_from_slice(effective);
        self.active_dsv_handle = dsv_handle;
        let mut ptr_count = 0usize;
        for &h in effective {
            if let Some(&p) = self.rtv_resources.get(&h) {
                self.active_rtv_ptrs[ptr_count] = p;
                ptr_count += 1;
            }
        }
        self.active_rtv_ptr_count = ptr_count;
        self.active_rtvs_dirty_marked = false;
        self.encoder.set_framebuffer_state(dsv_handle, effective);
    }

    pub fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32) {
        let vp = VirglViewport::from_d3d11(x, y, width, height, 0.0, 1.0);
        self.bound_viewports[0] = vp;
        self.bound_vp_count = 1;
        self.encoder.set_viewport_state(0, &[vp]);
    }

    pub fn set_vertex_buffers(&mut self, buffers: &[VirglVertexBuffer]) {
        self.encoder.set_vertex_buffers(buffers);
    }

    pub fn set_topology(&mut self, d3d_topology: u32) {
        if (33..=64).contains(&d3d_topology) {
            self.current_topology = PipePrimType::Patches;
            self.current_vertices_per_patch = d3d_topology - 32;
        } else {
            self.current_vertices_per_patch = 0;
            self.current_topology = match d3d_topology {
                1 => PipePrimType::Points,
                2 => PipePrimType::Lines,
                3 => PipePrimType::LineStrip,
                4 => PipePrimType::Triangles,
                5 => PipePrimType::TriangleStrip,
                10 => PipePrimType::LinesAdjacency,
                11 => PipePrimType::LineStripAdjacency,
                12 => PipePrimType::TrianglesAdjacency,
                13 => PipePrimType::TriangleStripAdjacency,
                _ => PipePrimType::Triangles,
            };
        }
    }

    pub fn clear_render_target(&mut self, color: [f32; 4]) {
        self.encoder.clear(PipeClearFlags::COLOR0, color, 1.0, 0);
    }

    pub fn clear_depth_stencil(&mut self, flags: u32, depth: f32, stencil: u8) {
        let mut clear_flags = 0u32;
        if (flags & 1) != 0 {
            clear_flags |= PipeClearFlags::DEPTH;
        }
        if (flags & 2) != 0 {
            clear_flags |= PipeClearFlags::STENCIL;
        }
        self.encoder
            .clear(clear_flags, [0.0; 4], depth as f64, stencil as u32);
    }

    /// Emits `VIRGL_CCMD_SET_SAMPLER_VIEWS` from slot `0` covering the full active prefix of
    /// `self.bound_srvs[stage_idx]` whenever the emitted table differs from the logical D3D11 table.
    ///
    /// Emitting from `start_slot = 0` prevents `virglrenderer`'s `vrend_set_num_sampler_views`
    /// truncation (which unbinds all slots `>= start_slot + num_views`) from wiping out higher
    /// texture slots (e.g. Direct2D `t1` glyph/mask textures when `t0` is updated).
    fn emit_sampler_views_if_changed(&mut self, stage_idx: usize, stage: PipeShaderType) {
        let mut active_len = 0usize;
        for slot in (0..32).rev() {
            if self.bound_srvs[stage_idx][slot] != 0 {
                active_len = slot + 1;
                break;
            }
        }
        if self.emitted_srv_counts[stage_idx] == active_len
            && self.emitted_srvs[stage_idx][..active_len] == self.bound_srvs[stage_idx][..active_len]
        {
            return;
        }
        if active_len > 0 {
            self.emitted_srvs[stage_idx][..active_len]
                .copy_from_slice(&self.bound_srvs[stage_idx][..active_len]);
        }
        if active_len < 32 {
            self.emitted_srvs[stage_idx][active_len..].fill(0);
        }
        self.emitted_srv_counts[stage_idx] = active_len;
        let snapshot = self.bound_srvs[stage_idx];
        self.encoder
            .set_sampler_views(stage, 0, &snapshot[..active_len]);
    }

    /// Emits `VIRGL_CCMD_BIND_SAMPLER_STATES` from slot `0` whenever `(count, handles[..count])`
    /// differs from the last table emitted to `virglrenderer`, properly zeroing truncated tail slots.
    fn emit_sampler_states_if_changed(
        &mut self,
        stage_idx: usize,
        stage: PipeShaderType,
        desired: &[u32],
    ) {
        let len = desired.len().min(16);
        if self.emitted_sampler_counts[stage_idx] == len
            && self.emitted_samplers[stage_idx][..len] == desired[..len]
        {
            return;
        }
        if len > 0 {
            self.emitted_samplers[stage_idx][..len].copy_from_slice(&desired[..len]);
        }
        if len < 16 {
            self.emitted_samplers[stage_idx][len..].fill(0);
        }
        self.emitted_sampler_counts[stage_idx] = len;
        self.encoder
            .bind_sampler_states(stage, 0, &desired[..len]);
    }

    /// Reconciles separate D3D11 SRV (`tN`) and Sampler (`sM`) bindings onto VirGL combined
    /// texture-sampler units (`SAMP[N]`) whenever the active shader or sampler table changed.
    #[inline]
    fn sync_sampler_bindings(&mut self) {
        if !(self.samplers_dirty[0]
            || self.samplers_dirty[1]
            || self.samplers_dirty[2]
            || self.samplers_dirty[3]
            || self.samplers_dirty[4]
            || self.samplers_dirty[5])
        {
            return;
        }
        self.sync_sampler_bindings_slow();
    }

    fn sync_sampler_bindings_slow(&mut self) {
        const STAGES: [PipeShaderType; 6] = [
            PipeShaderType::Vertex,
            PipeShaderType::Fragment,
            PipeShaderType::Geometry,
            PipeShaderType::TessCtrl,
            PipeShaderType::TessEval,
            PipeShaderType::Compute,
        ];
        for (idx, &stage) in STAGES.iter().enumerate() {
            if !self.samplers_dirty[idx] {
                continue;
            }
            self.samplers_dirty[idx] = false;
            let sh_handle = self.active_shaders[idx];
            if sh_handle != 0 {
                if let Some(pairs) = self.shader_sampler_pairs.get(&sh_handle) {
                    let mut max_slot = 0usize;
                    let mut combined = [0u32; 16];
                    for &(res_slot, samp_slot) in pairs {
                        let rs = res_slot as usize;
                        let ss = samp_slot as usize;
                        if rs < 16 && ss < 16 {
                            combined[rs] = self.bound_samplers[idx][ss];
                            if rs + 1 > max_slot {
                                max_slot = rs + 1;
                            }
                        }
                    }
                    if max_slot > 0 {
                        self.emit_sampler_states_if_changed(idx, stage, &combined[..max_slot]);
                    }
                    continue;
                }
            }
            // Fallback for shaders without remapped `shader_sampler_pairs` (or when `PSSetSamplers`
            // was deferred while a remapped shader was previously active): emit direct `bound_samplers`.
            let mut active_len = 0usize;
            for slot in (0..16).rev() {
                if self.bound_samplers[idx][slot] != 0 {
                    active_len = slot + 1;
                    break;
                }
            }
            if active_len > 0 {
                let bound = self.bound_samplers[idx];
                self.emit_sampler_states_if_changed(idx, stage, &bound[..active_len]);
            }
        }
    }

    /// Reconciles logical D3D11 `IASetVertexBuffers` bindings with the currently bound
    /// `InputLayout` (remapping VBO binding slots for instanced layouts to work around
    /// `virglrenderer`'s `glVertexBindingDivisor(i, ...)` bug).
    #[inline]
    fn sync_vertex_buffers(&mut self) {
        if !self.vbs_dirty {
            return;
        }
        self.sync_vertex_buffers_slow();
    }

    fn sync_vertex_buffers_slow(&mut self) {
        const EMPTY_VB: VirglVertexBuffer = VirglVertexBuffer {
            stride: 0,
            offset: 0,
            res_handle: 0,
        };
        let mut desired = [EMPTY_VB; 32];
        let mut desired_count: usize;
        if let Some(meta) = self.input_layouts.get(&self.bound_input_layout).copied() {
            if meta.needs_vbo_remap {
                desired_count = (meta.host_vbo_count as usize).min(32);
                for b in 0..desired_count {
                    let slot = meta.host_to_d3d_slot[b] as usize;
                    if slot < self.bound_vbs.len() {
                        desired[b] = self.bound_vbs[slot];
                    }
                }
            } else {
                desired_count = self.bound_vb_count.min(self.bound_vbs.len());
                desired[..desired_count].copy_from_slice(&self.bound_vbs[..desired_count]);
            }
        } else {
            desired_count = self.bound_vb_count.min(self.bound_vbs.len());
            desired[..desired_count].copy_from_slice(&self.bound_vbs[..desired_count]);
        }
        while desired_count > 0 && desired[desired_count - 1].res_handle == 0 {
            desired_count -= 1;
        }
        if self.emitted_vb_count != desired_count
            || self.emitted_vbs[..desired_count] != desired[..desired_count]
        {
            if desired_count > 0 {
                self.emitted_vbs[..desired_count].copy_from_slice(&desired[..desired_count]);
            }
            if desired_count < self.emitted_vbs.len() {
                self.emitted_vbs[desired_count..].fill(EMPTY_VB);
            }
            self.emitted_vb_count = desired_count;
            self.encoder.set_vertex_buffers(&desired[..desired_count]);
        }
        self.vbs_dirty = false;
    }

    /// Ensures the bound VirGL rasterizer state enables the exact `SV_ClipDistance` bitmask
    /// written by the active pre-rasterization shader (GS > DS > VS).
    ///
    /// D3D11 enables user clip planes automatically based on shader output declarations rather
    /// than `D3D11_RASTERIZER_DESC`, whereas OpenGL/VirGL requires `VIRGL_OBJ_RS_S3_CLIP_PLANE_ENABLE`.
    #[inline]
    fn sync_rasterizer_clip_planes(&mut self) {
        if self.shader_clip_masks.is_empty() && self.emitted_rs_handle == self.bound_rs_handle {
            return;
        }
        self.sync_rasterizer_clip_planes_slow();
    }

    fn sync_rasterizer_clip_planes_slow(&mut self) {
        let pre_rast_sh = if self.active_shaders[2] != 0 {
            self.active_shaders[2]
        } else if self.active_shaders[4] != 0 {
            self.active_shaders[4]
        } else {
            self.active_shaders[0]
        };
        let clip_mask = if pre_rast_sh != 0 {
            self.shader_clip_masks
                .get(&pre_rast_sh)
                .copied()
                .unwrap_or(0)
        } else {
            0
        };
        let base_rs = if self.bound_rs_handle != 0 {
            self.bound_rs_handle
        } else {
            self.default_rs_handle
        };
        let target_rs = if clip_mask == 0 || base_rs == 0 {
            base_rs
        } else if let Some(&(_, _, var_h)) = self
            .rs_clip_variants
            .iter()
            .find(|&&(b, m, _)| b == base_rs && m == clip_mask)
        {
            var_h
        } else {
            let mut st = self
                .rs_states
                .get(&base_rs)
                .copied()
                .unwrap_or_default();
            st.clip_plane_enable = clip_mask;
            let var_h = self.alloc_handle();
            self.encoder.create_rasterizer(var_h, &st);
            self.rs_clip_variants.push((base_rs, clip_mask, var_h));
            var_h
        };
        if target_rs != 0 && self.emitted_rs_handle != target_rs {
            self.emitted_rs_handle = target_rs;
            self.encoder
                .bind_object(VirglObjectType::Rasterizer, target_rs);
        }
    }

    pub fn draw(&mut self, vertex_count: u32, start_vertex: u32) {
        self.sync_vertex_buffers();
        self.sync_sampler_bindings();
        self.sync_rasterizer_clip_planes();
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_vertex,
            count: vertex_count,
            mode: self.current_topology,
            indexed: false,
            instance_count: 1,
            vertices_per_patch: self.current_vertices_per_patch,
            ..VirglDrawVbo::default()
        });
    }

    /// Adjusts `sub_ctx->ib.offset` for `StartIndexLocation` because upstream `virglrenderer`'s
    /// `vrend_draw_vbo` passes `(void*)(uintptr_t)sub_ctx->ib.offset` directly to `glDrawElements`
    /// and ignores `info->start` when `info->indexed == true`.
    fn prepare_indexed_draw_ib(&mut self, start_index: u32) {
        if self.bound_ib_res == 0 {
            return;
        }
        let eff_offset = self
            .bound_ib_base_offset
            .saturating_add(start_index.saturating_mul(self.current_index_size));
        if eff_offset != self.bound_ib_effective_offset {
            self.bound_ib_effective_offset = eff_offset;
            self.encoder
                .set_index_buffer(self.bound_ib_res, self.current_index_size, eff_offset);
        }
    }

    #[inline]
    fn indexed_primitive_restart(&self) -> (bool, u32) {
        let is_strip = matches!(
            self.current_topology,
            PipePrimType::LineStrip
                | PipePrimType::TriangleStrip
                | PipePrimType::LineStripAdjacency
                | PipePrimType::TriangleStripAdjacency
        );
        if is_strip {
            let idx = if self.current_index_size == 2 {
                0xFFFF
            } else {
                0xFFFF_FFFF
            };
            (true, idx)
        } else {
            (false, 0)
        }
    }

    pub fn draw_indexed(&mut self, index_count: u32, start_index: u32, base_vertex: i32) {
        self.sync_vertex_buffers();
        self.sync_sampler_bindings();
        self.sync_rasterizer_clip_planes();
        self.prepare_indexed_draw_ib(start_index);
        let (primitive_restart, restart_index) = self.indexed_primitive_restart();
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_index,
            count: index_count,
            mode: self.current_topology,
            indexed: true,
            instance_count: 1,
            index_bias: base_vertex,
            primitive_restart,
            restart_index,
            vertices_per_patch: self.current_vertices_per_patch,
            ..VirglDrawVbo::default()
        });
    }

    pub fn draw_instanced(
        &mut self,
        vertex_count_per_instance: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    ) {
        self.sync_vertex_buffers();
        self.sync_sampler_bindings();
        self.sync_rasterizer_clip_planes();
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_vertex,
            count: vertex_count_per_instance,
            mode: self.current_topology,
            indexed: false,
            instance_count,
            start_instance,
            vertices_per_patch: self.current_vertices_per_patch,
            ..VirglDrawVbo::default()
        });
    }

    pub fn draw_indexed_instanced(
        &mut self,
        index_count_per_instance: u32,
        instance_count: u32,
        start_index: u32,
        base_vertex: i32,
        start_instance: u32,
    ) {
        self.sync_vertex_buffers();
        self.sync_sampler_bindings();
        self.sync_rasterizer_clip_planes();
        self.prepare_indexed_draw_ib(start_index);
        let (primitive_restart, restart_index) = self.indexed_primitive_restart();
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_index,
            count: index_count_per_instance,
            mode: self.current_topology,
            indexed: true,
            instance_count,
            index_bias: base_vertex,
            start_instance,
            primitive_restart,
            restart_index,
            vertices_per_patch: self.current_vertices_per_patch,
            ..VirglDrawVbo::default()
        });
    }

    pub fn dispatch(&mut self, groups_x: u32, groups_y: u32, groups_z: u32) {
        if groups_x == 0 || groups_y == 0 || groups_z == 0 {
            return;
        }
        let cs_handle = self.active_shaders[PipeShaderType::Compute as usize];
        let block = self
            .shader_cs_block_sizes
            .get(&cs_handle)
            .copied()
            .unwrap_or([1, 1, 1]);
        self.sync_sampler_bindings();
        self.encoder
            .launch_grid(block, [groups_x, groups_y, groups_z]);
    }

    /// Flushes the encoded VirGL 3D command stream to `viogpu3d.sys` and returns the VirtIO fence ID.
    ///
    /// Always submits the VirGL payload in strict global FIFO order via `DxgkDdiEscape(Submit3d)`
    /// first so subsequent `Escape` operations (`TransferToHost3d`, `TransferFromHost3d`,
    /// `DestroyResource`, or cross-process shared surface reads) can NEVER overtake an earlier
    /// `CREATE_OBJECT` / `DRAW` stream queued in `VidSch`. On WDDM 2.0 devices, immediately
    /// follows with a 24-byte fence-linked `pfnSubmitCommandCb` so `VidSch` tracks host VirGL
    /// completion time and reports live 3D Engine % utilization in Windows Task Manager.
    pub fn flush(&mut self) -> Result<u64, viogpu_abi::ViogpuStatus> {
        // Always reset RTV dirty-marking state on flush (even when the encoder was already empty
        // after an auto-flush) so subsequent draws to the same still-bound RTV re-mark it dirty.
        self.active_rtvs_dirty_marked = false;
        if self.encoder.is_empty() {
            return Ok(self.last_submitted_fence);
        }
        // Zero-copy O(1) swap with reusable `flush_scratch` so re-entrant callers never
        // double-submit and repeated flushes perform zero heap allocations / copies.
        self.flush_scratch.clear();
        self.encoder.swap_dwords(&mut self.flush_scratch);
        let dwords = core::mem::take(&mut self.flush_scratch);

        // Split strictly on VirGL packet boundaries into <= 48 KiB chunks (matching Mesa VirGL's
        // 64 KiB command buffer discipline, fitting inside KMD's 68 KiB pooled DMA command buffer
        // tier, and staying safely below `VIOGPU_MAX_INLINE_SUBMIT_BYTES`).
        // Never drop `CREATE_SUB_CTX` / `CREATE_SHADER` / `CREATE_SURFACE` streams when DWM/D2D
        // queues > 256 KiB of commands before the first Present/Flush!
        const MAX_CHUNK_DWORDS: usize = 12 * 1024; // 48 KiB
        const HARD_LIMIT_DWORDS: usize = viogpu_abi::VIOGPU_MAX_INLINE_SUBMIT_BYTES / 4;

        let mut cursor = 0usize;
        let mut last_fence = self.last_submitted_fence;
        let mut total_submitted_bytes = 0u32;
        let mut submit_err: Option<viogpu_abi::ViogpuStatus> = None;

        while cursor < dwords.len() {
            let chunk_start = cursor;
            while cursor < dwords.len() {
                let (_, _, payload_len) = virgl_unpack_cmd0(dwords[cursor]);
                let pkt_dwords = 1usize + (payload_len as usize);
                if cursor + pkt_dwords > dwords.len() {
                    // Safety guard against malformed tail
                    cursor = dwords.len();
                    break;
                }
                let next_chunk_len = (cursor + pkt_dwords) - chunk_start;
                if next_chunk_len > MAX_CHUNK_DWORDS && cursor > chunk_start {
                    break;
                }
                if next_chunk_len > HARD_LIMIT_DWORDS && cursor > chunk_start {
                    break;
                }
                cursor += pkt_dwords;
            }

            let slice_dwords = &dwords[chunk_start..cursor];
            if slice_dwords.is_empty() {
                break;
            }
            total_submitted_bytes =
                total_submitted_bytes.saturating_add((slice_dwords.len() * 4) as u32);

            match escape_submit_3d_dwords(self.transport.as_mut(), self.ctx_id, slice_dwords) {
                Ok(fence) => {
                    last_fence = fence;
                    self.last_submitted_fence = fence;
                }
                Err(st) => {
                    self.report_diag(
                        viogpu_abi::umd_diag_flags::SUBMIT_3D_FAIL,
                        (st as i32) as u32,
                        0,
                    );
                    submit_err = Some(st);
                    break;
                }
            }
        }

        // Return `dwords` backing storage to `self.flush_scratch` (trimming if huge) for reuse.
        self.flush_scratch = dwords;
        self.flush_scratch.clear();
        if self.flush_scratch.capacity() > 128 * 1024 {
            self.flush_scratch.shrink_to(16 * 1024);
        }
        self.active_rtvs_dirty_marked = false;
        // Stamp any pending queries ended before this flush with `last_fence` so `QueryGetData`
        // can poll non-blockingly without re-flushing.
        if !self.queries.is_empty() {
            for q in self.queries.values_mut() {
                if q.needs_flush {
                    q.submitted_fence = last_fence;
                    q.needs_flush = false;
                }
            }
        }
        if let Some(st) = submit_err {
            return Err(st);
        }

        if self.interface_version >= D3DWDDM2_0_DDI_INTERFACE_VERSION
            && self.cmd_buf_gpu_va != 0
            && !self.h_kmt_context.is_null()
            && !self.kt_callbacks.is_null()
            && !self.h_rt_device.is_null()
        {
            unsafe {
                // WDDM 2.0 contract: wait on any outstanding `PagingFenceValue` from
                // `pfnMapGpuVirtualAddressCb` / `pfnMakeResidentCb` / `pfnReclaimAllocations2Cb`
                // before submitting work referencing those GPU VAs on `h_kmt_context`.
                self.sync_paging_fence_for_gpu();
                if let Some(submit_cb) = (*self.kt_callbacks).pfnSubmitCommandCb {
                    let mut submit_priv = viogpu_abi::ViogpuSubmitPrivateData::new(
                        self.ctx_id,
                        total_submitted_bytes,
                        last_fence,
                    );
                    let mut req: D3DDDICB_SUBMITCOMMAND = core::mem::zeroed();
                    req.Commands = self.cmd_buf_gpu_va;
                    req.CommandLength = 64;
                    req.BroadcastContextCount = 1;
                    req.BroadcastContext[0] = self.h_kmt_context;
                    req.pPrivateDriverData =
                        (&mut submit_priv as *mut viogpu_abi::ViogpuSubmitPrivateData) as PVOID;
                    req.PrivateDriverDataSize =
                        size_of::<viogpu_abi::ViogpuSubmitPrivateData>() as UINT;
                    let hr = submit_cb(self.h_rt_device, &req);
                    if hr != S_OK && umd_trace_enabled() {
                        eprintln!(
                            "[viogpu3d_umd] pfnSubmitCommandCb returned 0x{:08X} (va=0x{:X} len={} fence={})",
                            hr as u32, req.Commands, req.CommandLength, last_fence
                        );
                    }
                }
            }
        }

        Ok(last_fence)
    }

    /// Reports a WDK-allowed error/status HRESULT back to the D3D11 core runtime via
    /// `pfnSetErrorCb`. Never call with `S_OK`.
    #[inline]
    pub fn set_error(&self, hr: HRESULT) {
        if hr == S_OK {
            return;
        }
        if let Some(cb) = self.pfn_set_error_cb {
            if !self.h_rt_core_layer.handle.is_null() {
                unsafe {
                    cb(self.h_rt_core_layer, hr);
                }
            }
        }
    }

    #[inline]
    pub fn note_paging_fence(&mut self, fence: u64) {
        if fence > self.pending_paging_fence {
            self.pending_paging_fence = fence;
        }
    }

    /// Inserts a GPU wait on the WDDM 2.0 paging monitored fence whenever newly mapped/made-resident
    /// allocations have a pending `PagingFenceValue` not yet observed on `paging_fence_va`.
    pub unsafe fn sync_paging_fence_for_gpu(&mut self) {
        let target = self.pending_paging_fence;
        if target == 0
            || target <= self.waited_paging_fence
            || self.h_paging_sync_object == 0
            || self.h_kmt_context.is_null()
            || self.kt_callbacks.is_null()
            || self.h_rt_device.is_null()
        {
            return;
        }
        if !self.paging_fence_va.is_null() {
            let cur = core::ptr::read_volatile(self.paging_fence_va);
            if cur >= target {
                self.waited_paging_fence = target;
                return;
            }
        }
        if let Some(wait_gpu_cb) = (*self.kt_callbacks).pfnWaitForSynchronizationObjectFromGpuCb {
            let handles = [self.h_paging_sync_object];
            let fence_vals = [target];
            let mut req: D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU = core::mem::zeroed();
            req.hContext = self.h_kmt_context;
            req.ObjectCount = 1;
            req.ObjectHandleArray = handles.as_ptr();
            req.u.MonitoredFenceValueArray = fence_vals.as_ptr();
            if wait_gpu_cb(self.h_rt_device, &req) == S_OK {
                self.waited_paging_fence = target;
            }
        }
    }

    /// Flushes and waits for GPU completion of the submitted VirtIO fence.
    pub fn finish(&mut self, timeout_ms: u32) -> Result<bool, viogpu_abi::ViogpuStatus> {
        let fence = self.flush()?;
        if fence == 0 {
            return Ok(true);
        }
        escape_wait_fence(self.transport.as_mut(), fence, timeout_ms)
    }

    /// Flushes all pending VirGL commands in strict FIFO order and waits for host completion
    /// before CPU readback (`Map(READ)` or Aperture `pfnLock2Cb`).
    pub fn finish_for_readback(&mut self, timeout_ms: u32) -> Result<bool, viogpu_abi::ViogpuStatus> {
        self.finish(timeout_ms)
    }
}

impl Drop for UmdDevice {
    fn drop(&mut self) {
        let _ = self.finish(500);
        if !self.kt_callbacks.is_null() && !self.h_rt_device.is_null() {
            unsafe {
                let kt = &*self.kt_callbacks;
                if self.cmd_buf_alloc != 0 {
                    if let Some(evict_cb) = kt.pfnEvictCb {
                        let handles = [self.cmd_buf_alloc];
                        let mut ev = D3DDDICB_EVICT {
                            NumAllocations: 1,
                            AllocationList: handles.as_ptr(),
                            Flags: 0,
                            NumBytesToTrim: 0,
                        };
                        let _ = evict_cb(self.h_rt_device, &mut ev);
                    }
                    if self.cmd_buf_gpu_va != 0 {
                        if let Some(free_va) = kt.pfnFreeGpuVirtualAddressCb {
                            let req = D3DDDICB_FREEGPUVIRTUALADDRESS {
                                BaseAddress: self.cmd_buf_gpu_va,
                                Size: 4096,
                            };
                            let _ = free_va(self.h_rt_device, &req);
                        }
                        self.cmd_buf_gpu_va = 0;
                    }
                    let handle_list = [self.cmd_buf_alloc];
                    if let Some(dealloc2_fn) = kt.pfnDeallocate2Cb {
                        let req = D3DDDICB_DEALLOCATE2 {
                            hResource: core::ptr::null_mut(),
                            NumAllocations: 1,
                            HandleList: handle_list.as_ptr(),
                            Flags: 0,
                        };
                        let _ = dealloc2_fn(self.h_rt_device, &req);
                    } else if let Some(dealloc_fn) = kt.pfnDeallocateCb {
                        let req = D3DDDICB_DEALLOCATE {
                            hResource: core::ptr::null_mut(),
                            NumAllocations: 1,
                            HandleList: handle_list.as_ptr(),
                        };
                        let _ = dealloc_fn(self.h_rt_device, &req);
                    }
                    self.cmd_buf_alloc = 0;
                }
                if !self.h_kmt_context.is_null() {
                    if let Some(destroy_ctx) = kt.pfnDestroyContextCb {
                        let req = D3DDDICB_DESTROYCONTEXT {
                            hContext: self.h_kmt_context,
                        };
                        let _ = destroy_ctx(self.h_rt_device, &req);
                    }
                    self.h_kmt_context = core::ptr::null_mut();
                }
                if self.h_paging_queue != 0 {
                    if let Some(destroy_pq) = kt.pfnDestroyPagingQueueCb {
                        let req = D3DDDI_DESTROYPAGINGQUEUE {
                            hPagingQueue: self.h_paging_queue,
                        };
                        let _ = destroy_pq(self.h_rt_device, &req);
                    }
                    self.h_paging_queue = 0;
                    self.h_paging_sync_object = 0;
                    self.paging_fence_va = core::ptr::null();
                }
            }
        }
        for ring_id in core::mem::take(&mut self.upload_rings) {
            if ring_id != 0 {
                let _ = escape_destroy_resource(self.transport.as_mut(), self.ctx_id, ring_id);
            }
        }
        let res_list = core::mem::take(&mut self.resources);
        for res_id in res_list {
            let _ = escape_destroy_resource(self.transport.as_mut(), self.ctx_id, res_id);
        }
        if self.ctx_id != 0 {
            let _ = escape_destroy_context(self.transport.as_mut(), self.ctx_id);
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers for reading/writing runtime-allocated D3D11 private handle slots
// ---------------------------------------------------------------------------

#[inline]
unsafe fn read_handle_u32(ptr: PVOID) -> u32 {
    if ptr.is_null() {
        0
    } else {
        *(ptr as *const u32)
    }
}

#[inline]
unsafe fn write_handle_u32(ptr: PVOID, val: u32) {
    if !ptr.is_null() {
        *(ptr as *mut u32) = val;
    }
}

#[inline]
unsafe fn get_dev<'a>(h: D3D10DDI_HDEVICE) -> Option<&'a mut UmdDevice> {
    if h.pDrvPrivate.is_null() {
        return None;
    }
    let ptr = *(h.pDrvPrivate as *const *mut UmdDevice);
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

#[inline]
unsafe fn get_res<'a>(h: D3D10DDI_HRESOURCE) -> Option<&'a mut UmdResource> {
    if h.pDrvPrivate.is_null() {
        return None;
    }
    let ptr = *(h.pDrvPrivate as *const *mut UmdResource);
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

fn map_d3d11_bind_flags(bind: u32, dimension: u32) -> u32 {
    // Upstream `virglrenderer`'s `check_resource_valid` and `vrend_resource_alloc_buffer`
    // validate `PIPE_BUFFER` bind flags with exact `==` comparisons (rejecting multi-flag
    // combinations like `VERTEX_BUFFER | INDEX_BUFFER` with `-EINVAL`!). OpenGL buffer objects
    // can be bound to any target regardless of creation target, so pick one canonical VirGL flag.
    if dimension == D3D10DDIRESOURCE_BUFFER || dimension == D3D11DDIRESOURCE_BUFFEREX {
        if (bind & D3D10_DDI_BIND_SHADER_RESOURCE) != 0 {
            return PipeBindFlags::SAMPLER_VIEW;
        }
        if (bind & D3D10_DDI_BIND_CONSTANT_BUFFER) != 0 {
            return PipeBindFlags::CONSTANT_BUFFER;
        }
        if (bind & D3D10_DDI_BIND_INDEX_BUFFER) != 0 {
            return PipeBindFlags::INDEX_BUFFER;
        }
        if (bind & D3D10_DDI_BIND_VERTEX_BUFFER) != 0 {
            return PipeBindFlags::VERTEX_BUFFER;
        }
        if (bind & D3D11_DDI_BIND_UNORDERED_ACCESS) != 0 {
            return PipeBindFlags::SHADER_BUFFER;
        }
        if (bind & D3D10_DDI_BIND_STREAM_OUTPUT) != 0 {
            return PipeBindFlags::STREAM_OUTPUT;
        }
        return PipeBindFlags::VERTEX_BUFFER;
    }

    let mut pipe_bind = 0u32;
    if (bind & D3D10_DDI_BIND_SHADER_RESOURCE) != 0 {
        pipe_bind |= PipeBindFlags::SAMPLER_VIEW;
    }
    if (bind & D3D10_DDI_BIND_RENDER_TARGET) != 0 {
        pipe_bind |= PipeBindFlags::RENDER_TARGET;
    }
    if (bind & D3D10_DDI_BIND_DEPTH_STENCIL) != 0 {
        pipe_bind |= PipeBindFlags::DEPTH_STENCIL;
    }
    if (bind & D3D10_DDI_BIND_PRESENT) != 0 {
        pipe_bind |= PipeBindFlags::SCANOUT | PipeBindFlags::DISPLAY_TARGET | PipeBindFlags::RENDER_TARGET;
    }
    if (bind & D3D11_DDI_BIND_UNORDERED_ACCESS) != 0 {
        pipe_bind |= PipeBindFlags::SHADER_BUFFER | PipeBindFlags::SAMPLER_VIEW;
    }
    if pipe_bind == 0 {
        pipe_bind = PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::RENDER_TARGET;
    }
    pipe_bind
}

fn map_d3d11_dimension(dim: u32) -> PipeTextureTarget {
    match dim {
        D3D10DDIRESOURCE_BUFFER | D3D11DDIRESOURCE_BUFFEREX => PipeTextureTarget::Buffer,
        D3D10DDIRESOURCE_TEXTURE1D => PipeTextureTarget::Texture1d,
        D3D10DDIRESOURCE_TEXTURE2D => PipeTextureTarget::Texture2d,
        D3D10DDIRESOURCE_TEXTURE3D => PipeTextureTarget::Texture3d,
        D3D10DDIRESOURCE_TEXTURECUBE => PipeTextureTarget::TextureCube,
        _ => PipeTextureTarget::Texture2d,
    }
}

/// Maximum payload bytes per single `D3DKMTEscape` 3D transfer (36 MiB) so an entire 4K BGRA8
/// frame (`3840x2160x4 = 33.2 MiB`) transfers in ONE VirtIO command & ONE host `glReadPixels`.
const MAX_ESCAPE_TRANSFER_BYTES: usize = 36 * 1024 * 1024;

/// Expands `rows` of 1-BPP `DXGI_FORMAT_A8_UNORM` pixels (`width` pixels/row, stride `src_row_pitch`)
/// into tightly packed 4-BPP `PIPE_FORMAT_R8G8B8A8_UNORM` (`[0, 0, 0, alpha]`) inside `dst_rgba`.
unsafe fn expand_a8_rows_to_rgba8(
    src_ptr: *const u8,
    src_row_pitch: usize,
    width: usize,
    rows: usize,
    dst_rgba: &mut Vec<u8>,
) {
    let total_bytes = width.saturating_mul(rows).saturating_mul(4);
    dst_rgba.clear();
    if dst_rgba.capacity() < total_bytes {
        dst_rgba.reserve(total_bytes);
    }
    dst_rgba.set_len(total_bytes);
    let dst_ptr = dst_rgba.as_mut_ptr();
    let copy_cols = width.min(src_row_pitch);
    for r in 0..rows {
        let s_row = src_ptr.add(r.saturating_mul(src_row_pitch));
        let d_row = dst_ptr.add(r.saturating_mul(width).saturating_mul(4));
        for x in 0..copy_cols {
            let a = *s_row.add(x);
            let px = (a as u32) << 24;
            core::ptr::write_unaligned(d_row.add(x * 4) as *mut u32, px);
        }
        if copy_cols < width {
            core::ptr::write_bytes(
                d_row.add(copy_cols * 4),
                0,
                (width - copy_cols).saturating_mul(4),
            );
        }
    }
}

/// Unpacks tightly packed 4-BPP `PIPE_FORMAT_R8G8B8A8_UNORM` rows into 1-BPP `DXGI_FORMAT_A8_UNORM`
/// rows (extracting byte 3 = alpha of each pixel) and returns whether any non-zero alpha was seen.
unsafe fn unpack_rgba8_rows_to_a8(
    src_rgba: &[u8],
    width: usize,
    rows: usize,
    dst_ptr: *mut u8,
    dst_row_pitch: usize,
    dst_byte_offset: usize,
    dst_total_len: usize,
) -> bool {
    let mut saw_nonzero = false;
    for r in 0..rows {
        let dst_row_off = dst_byte_offset.saturating_add(r.saturating_mul(dst_row_pitch));
        let src_row_off = r.saturating_mul(width).saturating_mul(4);
        if dst_row_off >= dst_total_len || src_row_off >= src_rgba.len() {
            break;
        }
        let max_cols = width
            .min(dst_total_len.saturating_sub(dst_row_off))
            .min((src_rgba.len().saturating_sub(src_row_off)) / 4);
        let d_row = dst_ptr.add(dst_row_off);
        let s_row = src_rgba.as_ptr().add(src_row_off);
        for x in 0..max_cols {
            let a = *s_row.add(x * 4 + 3);
            *d_row.add(x) = a;
            if a != 0 {
                saw_nonzero = true;
            }
        }
    }
    saw_nonzero
}

/// Expands 1-bit MSB-first `DXGI_FORMAT_R1_UNORM` rows into 1-BPP `PIPE_FORMAT_R8_UNORM`
/// (`0x00` / `0xFF`) so host transfers match `virglrenderer`'s `PIPE_FORMAT_R8_UNORM` stride.
unsafe fn expand_r1_rows_to_r8(
    src_ptr: *const u8,
    src_row_pitch: usize,
    x_bit_offset: usize,
    width: usize,
    rows: usize,
    out: &mut Vec<u8>,
) {
    let needed = rows.saturating_mul(width);
    out.clear();
    if out.capacity() < needed {
        out.reserve(needed);
    }
    out.set_len(needed);
    for r in 0..rows {
        let src_row = src_ptr.add(r.saturating_mul(src_row_pitch));
        let dst_row = out.as_mut_ptr().add(r.saturating_mul(width));
        for x in 0..width {
            let bit_idx = x_bit_offset.saturating_add(x);
            let byte_idx = bit_idx >> 3;
            let bit_mask = 0x80u8 >> (bit_idx & 7);
            let v = if byte_idx < src_row_pitch && (*src_row.add(byte_idx) & bit_mask) != 0 {
                0xFFu8
            } else {
                0x00u8
            };
            *dst_row.add(x) = v;
        }
    }
}

/// Uploads a 2D rectangle of 1-bit `DXGI_FORMAT_R1_UNORM` pixels into a host VirGL
/// `PIPE_FORMAT_R8_UNORM` texture without triggering `IOV data size exceeds resource capacity`.
#[allow(clippy::too_many_arguments)]
unsafe fn upload_r1_rect_to_r8_host(
    dev: &mut UmdDevice,
    host_res_id: u32,
    level: u32,
    layer: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    src_ptr: *const u8,
    src_row_pitch: usize,
) {
    if host_res_id == 0 || w == 0 || h == 0 || src_ptr.is_null() {
        return;
    }
    let width = w as usize;
    let rows = h as usize;
    let host_total_bytes = rows.saturating_mul(width);
    if host_total_bytes == 0 {
        return;
    }

    if host_total_bytes <= 40 * 1024 {
        let mut packed = core::mem::take(&mut dev.pack_scratch);
        expand_r1_rows_to_r8(src_ptr, src_row_pitch, 0, width, rows, &mut packed);
        dev.encoder.resource_inline_write(
            host_res_id,
            level,
            0,
            w,
            host_total_bytes as u32,
            x0,
            y0,
            layer,
            w,
            h,
            1,
            &packed[..host_total_bytes],
        );
        dev.pack_scratch = packed;
        dev.trim_pack_scratch();
        dev.maybe_auto_flush();
        return;
    }

    let _ = dev.flush();
    let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / width.max(1)).max(1);
    let mut packed = core::mem::take(&mut dev.pack_scratch);
    let mut row = 0usize;
    while row < rows {
        let chunk_rows = rows_per_chunk.min(rows - row);
        let chunk_bytes = chunk_rows.saturating_mul(width);
        expand_r1_rows_to_r8(
            src_ptr.add(row.saturating_mul(src_row_pitch)),
            src_row_pitch,
            0,
            width,
            chunk_rows,
            &mut packed,
        );
        let box3d = VirtioGpuBox {
            x: x0,
            y: y0.saturating_add(row as u32),
            z: layer,
            w,
            h: chunk_rows as u32,
            d: 1,
        };
        if let Ok(fence) = escape_transfer_to_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            host_res_id,
            box3d,
            0,
            level,
            w,
            chunk_bytes as u32,
            &packed[..chunk_bytes],
        ) {
            if fence != 0 && row + chunk_rows < rows {
                let _ = escape_wait_fence(dev.transport.as_mut(), fence, 2000);
            }
        }
        row += chunk_rows;
    }
    dev.pack_scratch = packed;
    dev.trim_pack_scratch();
}

/// Uploads a 2D rectangle of 1-BPP `DXGI_FORMAT_A8_UNORM` pixels into a host VirGL
/// `PIPE_FORMAT_R8G8B8A8_UNORM` texture, using in-stream `resource_inline_write` for payloads
/// `<= 40 KiB` and chunked `escape_transfer_to_host_3d` for larger rectangles.
#[allow(clippy::too_many_arguments)]
unsafe fn upload_a8_rect_to_rgba8_host(
    dev: &mut UmdDevice,
    host_res_id: u32,
    level: u32,
    layer: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    src_ptr: *const u8,
    src_row_pitch: usize,
) {
    if host_res_id == 0 || w == 0 || h == 0 || src_ptr.is_null() {
        return;
    }
    let width = w as usize;
    let rows = h as usize;
    let host_row_bytes = width.saturating_mul(4);
    let host_total_bytes = rows.saturating_mul(host_row_bytes);
    if host_row_bytes == 0 || host_total_bytes == 0 {
        return;
    }

    if host_total_bytes <= 40 * 1024 {
        let mut packed = core::mem::take(&mut dev.pack_scratch);
        expand_a8_rows_to_rgba8(src_ptr, src_row_pitch, width, rows, &mut packed);
        dev.encoder.resource_inline_write(
            host_res_id,
            level,
            0,
            host_row_bytes as u32,
            host_total_bytes as u32,
            x0,
            y0,
            layer,
            w,
            h,
            1,
            &packed[..host_total_bytes],
        );
        dev.pack_scratch = packed;
        dev.trim_pack_scratch();
        dev.maybe_auto_flush();
        return;
    }

    let _ = dev.flush();
    let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / host_row_bytes).max(1);
    let mut packed = core::mem::take(&mut dev.pack_scratch);
    let mut row = 0usize;
    while row < rows {
        let chunk_rows = rows_per_chunk.min(rows - row);
        let chunk_bytes = chunk_rows.saturating_mul(host_row_bytes);
        expand_a8_rows_to_rgba8(
            src_ptr.add(row.saturating_mul(src_row_pitch)),
            src_row_pitch,
            width,
            chunk_rows,
            &mut packed,
        );
        let box3d = VirtioGpuBox {
            x: x0,
            y: y0.saturating_add(row as u32),
            z: layer,
            w,
            h: chunk_rows as u32,
            d: 1,
        };
        if let Ok(fence) = escape_transfer_to_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            host_res_id,
            box3d,
            0,
            level,
            host_row_bytes as u32,
            chunk_bytes as u32,
            &packed[..chunk_bytes],
        ) {
            if fence != 0 && row + chunk_rows < rows {
                let _ = escape_wait_fence(dev.transport.as_mut(), fence, 2000);
            }
        }
        row += chunk_rows;
    }
    dev.pack_scratch = packed;
    dev.trim_pack_scratch();
}

/// Downloads a 2D rectangle from a host VirGL `PIPE_FORMAT_R8G8B8A8_UNORM` texture backing a
/// `DXGI_FORMAT_A8_UNORM` resource and unpacks the alpha channel into a 1-BPP CPU destination.
/// Returns `(transfer_failed, saw_nonzero)`.
#[allow(clippy::too_many_arguments)]
unsafe fn download_rgba8_rect_to_a8_cpu(
    dev: &mut UmdDevice,
    host_res_id: u32,
    level: u32,
    layer: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_row_pitch: usize,
    dst_x_offset: usize,
    dst_y_offset: usize,
    dst_total_len: usize,
) -> (bool, bool) {
    if host_res_id == 0 || w == 0 || h == 0 || dst_ptr.is_null() {
        return (false, false);
    }
    let width = w as usize;
    let rows = h as usize;
    let host_row_bytes = width.saturating_mul(4);
    let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / host_row_bytes.max(1)).max(1);
    let mut packed = core::mem::take(&mut dev.pack_scratch);
    let mut transfer_failed = false;
    let mut saw_nonzero = false;
    let mut row = 0usize;
    while row < rows {
        let chunk_rows = rows_per_chunk.min(rows - row);
        let chunk_bytes = chunk_rows.saturating_mul(host_row_bytes);
        packed.clear();
        if packed.capacity() < chunk_bytes {
            packed.reserve(chunk_bytes);
        }
        packed.set_len(chunk_bytes);
        let box3d = VirtioGpuBox {
            x: x0,
            y: y0.saturating_add(row as u32),
            z: layer,
            w,
            h: chunk_rows as u32,
            d: 1,
        };
        if escape_transfer_from_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            host_res_id,
            box3d,
            0,
            level,
            host_row_bytes as u32,
            chunk_bytes as u32,
            &mut packed[..chunk_bytes],
        )
        .is_err()
        {
            transfer_failed = true;
        } else {
            let dst_off = (dst_y_offset.saturating_add(row))
                .saturating_mul(dst_row_pitch)
                .saturating_add(dst_x_offset);
            if unpack_rgba8_rows_to_a8(
                &packed[..chunk_bytes],
                width,
                chunk_rows,
                dst_ptr,
                dst_row_pitch,
                dst_off,
                dst_total_len,
            ) {
                saw_nonzero = true;
            }
        }
        row += chunk_rows;
    }
    dev.pack_scratch = packed;
    dev.trim_pack_scratch();
    (transfer_failed, saw_nonzero)
}

/// Per-half capacity (2 MiB) of the ping-pong GPU-synchronized buffer upload ring.
const UPLOAD_RING_HALF_BYTES: u32 = 2 * 1024 * 1024;
/// Maximum buffer update size staged via in-stream `RESOURCE_INLINE_WRITE` packets (40 KiB each)
/// without flushing or issuing `DxgkDdiEscape(TransferToHost3d)`.
const INLINE_RING_STAGE_MAX_BYTES: usize = 128 * 1024;
const INLINE_RING_PKT_MAX_BYTES: usize = 40 * 1024;

/// Finds the minimal modified byte range `[start, end)` between `cur` and `prev` (same length)
/// using `u64` word comparisons, aligned to 4-byte boundaries for VirGL inline/copy transfers.
/// Returns `None` if both buffers are bit-for-bit identical.
fn find_dirty_byte_range(cur: &[u8], prev: &[u8]) -> Option<(usize, usize)> {
    let len = cur.len().min(prev.len());
    if len == 0 {
        return None;
    }
    let words = len / 8;
    let mut start_word = 0usize;
    while start_word < words {
        let off = start_word * 8;
        let a = u64::from_ne_bytes(cur[off..off + 8].try_into().unwrap());
        let b = u64::from_ne_bytes(prev[off..off + 8].try_into().unwrap());
        if a != b {
            break;
        }
        start_word += 1;
    }
    let mut start = start_word * 8;
    while start < len && cur[start] == prev[start] {
        start += 1;
    }
    if start >= len {
        return None;
    }
    let mut end = len;
    while end >= start + 8 {
        let off = end - 8;
        let a = u64::from_ne_bytes(cur[off..off + 8].try_into().unwrap());
        let b = u64::from_ne_bytes(prev[off..off + 8].try_into().unwrap());
        if a != b {
            break;
        }
        end = off;
    }
    while end > start && cur[end - 1] == prev[end - 1] {
        end -= 1;
    }
    let aligned_start = start & !3;
    let aligned_end = ((end + 3) & !3).min(len);
    if aligned_start < aligned_end {
        Some((aligned_start, aligned_end))
    } else {
        Some((start, end))
    }
}

/// Uploads `data` to host `PIPE_BUFFER` `dst_res_id` at byte offset `dst_off` in strict
/// GPU-timeline order relative to any prior or subsequent `DRAW_VBO` commands.
///
/// Upstream `virglrenderer`'s `vrend_renderer_transfer_write_iov` maps `VREND_STORAGE_GL_BUFFER`
/// with `GL_MAP_UNSYNCHRONIZED_BIT` whenever `!info->synchronized`, which is true for BOTH
/// `VIRGL_CCMD_RESOURCE_INLINE_WRITE` and `VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D`. Writing directly
/// to a bound Constant/Vertex/Index buffer overwrites host GPU VRAM while earlier draws are still
/// executing. Staging into an idle slice of a ping-pong ring buffer followed by
/// `VIRGL_CCMD_RESOURCE_COPY_REGION` (`glCopyBufferSubData`) preserves strict FIFO GPU ordering
/// with zero per-draw stalls.
fn upload_buffer_synchronized(
    dev: &mut UmdDevice,
    dst_res_id: u32,
    dst_off: usize,
    data: &[u8],
) {
    if dst_res_id == 0 || data.is_empty() {
        return;
    }
    let mut copied = 0usize;
    while copied < data.len() {
        let remaining = data.len() - copied;
        let chunk_len = remaining.min(UPLOAD_RING_HALF_BYTES as usize);
        let alloc_len = ((chunk_len as u32).saturating_add(15)) & !15;
        let mut cur = dev.upload_ring_active;
        if dev.upload_ring_cursor.saturating_add(alloc_len) > UPLOAD_RING_HALF_BYTES {
            let fence = dev.flush().unwrap_or(dev.last_submitted_fence);
            dev.upload_ring_fences[cur] = fence;
            let next = 1 - cur;
            dev.upload_ring_active = next;
            dev.upload_ring_cursor = 0;
            let wait_f = dev.upload_ring_fences[next];
            if wait_f != 0 {
                let ready = matches!(
                    escape_wait_fence(dev.transport.as_mut(), wait_f, 2000),
                    Ok(true)
                ) || matches!(
                    escape_wait_fence(dev.transport.as_mut(), wait_f, 2000),
                    Ok(true)
                );
                if ready {
                    dev.upload_ring_fences[next] = 0;
                }
            }
            cur = next;
        }

        let ring_res_id = dev.ensure_upload_ring(cur);
        if ring_res_id == 0 {
            // Fallback if staging ring allocation failed: wait for the host GPU to drain before
            // issuing an unsynchronized direct write so in-flight draws are never stomped.
            let _ = dev.finish(2000);
            let chunk = &data[copied..];
            if chunk.len() <= 40 * 1024 {
                dev.encoder.resource_inline_write(
                    dst_res_id,
                    0,
                    0,
                    chunk.len() as u32,
                    0,
                    (dst_off + copied) as u32,
                    0,
                    0,
                    chunk.len() as u32,
                    1,
                    1,
                    chunk,
                );
                dev.maybe_auto_flush();
            } else {
                let mut sub_off = 0usize;
                while sub_off < chunk.len() {
                    let sub_len = (chunk.len() - sub_off).min(MAX_ESCAPE_TRANSFER_BYTES);
                    let cur_dst = dst_off + copied + sub_off;
                    let box3d = VirtioGpuBox {
                        x: cur_dst as u32,
                        y: 0,
                        z: 0,
                        w: sub_len as u32,
                        h: 1,
                        d: 1,
                    };
                    let _ = escape_transfer_to_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        dst_res_id,
                        box3d,
                        cur_dst as u64,
                        0,
                        0,
                        0,
                        &chunk[sub_off..sub_off + sub_len],
                    );
                    sub_off += sub_len;
                }
            }
            return;
        }

        let src_off = dev.upload_ring_cursor;
        let chunk = &data[copied..copied + chunk_len];
        if chunk_len <= INLINE_RING_STAGE_MAX_BYTES {
            let mut sub_off = 0usize;
            while sub_off < chunk_len {
                let sub_len = (chunk_len - sub_off).min(INLINE_RING_PKT_MAX_BYTES);
                dev.encoder.resource_inline_write(
                    ring_res_id,
                    0,
                    0,
                    sub_len as u32,
                    0,
                    src_off.saturating_add(sub_off as u32),
                    0,
                    0,
                    sub_len as u32,
                    1,
                    1,
                    &chunk[sub_off..sub_off + sub_len],
                );
                sub_off += sub_len;
            }
        } else {
            let _ = dev.flush();
            let mut sub_off = 0usize;
            while sub_off < chunk_len {
                let sub_len = (chunk_len - sub_off).min(MAX_ESCAPE_TRANSFER_BYTES);
                let cur_src = (src_off as usize).saturating_add(sub_off);
                let box3d = VirtioGpuBox {
                    x: cur_src as u32,
                    y: 0,
                    z: 0,
                    w: sub_len as u32,
                    h: 1,
                    d: 1,
                };
                let _ = escape_transfer_to_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    ring_res_id,
                    box3d,
                    cur_src as u64,
                    0,
                    0,
                    0,
                    &chunk[sub_off..sub_off + sub_len],
                );
                sub_off += sub_len;
            }
        }
        dev.encoder.resource_copy_region(
            dst_res_id,
            0,
            (dst_off + copied) as u32,
            0,
            0,
            ring_res_id,
            0,
            src_off,
            0,
            0,
            chunk_len as u32,
            1,
            1,
        );
        dev.upload_ring_cursor = src_off.saturating_add(alloc_len);
        dev.maybe_auto_flush();
        copied += chunk_len;
    }
}

/// Mirrors a GPU-side byte range `[dst_off .. dst_off + len)` from `res.host_res_id` into any
/// multi-format or range-sliced `GL_TEXTURE_BUFFER` alias buffers created for `res`.
fn mirror_buffer_tbo_aliases(dev: &mut UmdDevice, res: &UmdResource, dst_off: u32, len: u32) {
    if res.host_res_id == 0 || len == 0 || res.tbo_alias_res.is_empty() {
        return;
    }
    let upd_end = dst_off.saturating_add(len);
    let mut mirrored = false;
    for alias in &res.tbo_alias_res {
        if alias.host_res_id == 0 || alias.byte_len == 0 {
            continue;
        }
        let alias_end = alias.src_byte_offset.saturating_add(alias.byte_len);
        let ov_start = dst_off.max(alias.src_byte_offset);
        let ov_end = upd_end.min(alias_end);
        if ov_end > ov_start {
            dev.encoder.resource_copy_region(
                alias.host_res_id,
                0,
                ov_start - alias.src_byte_offset,
                0,
                0,
                res.host_res_id,
                0,
                ov_start,
                0,
                0,
                ov_end - ov_start,
                1,
                1,
            );
            mirrored = true;
        }
    }
    if mirrored {
        dev.maybe_auto_flush();
    }
}

fn upload_resource_to_host(dev: &mut UmdDevice, res: &mut UmdResource) {
    if res.host_res_id == 0 || res.shadow.is_empty() {
        return;
    }
    let total_len = res.byte_size.min(res.shadow.len());
    if total_len == 0 {
        return;
    }
    if res.target == PipeTextureTarget::Buffer {
        let can_diff = res.is_cpu_mappable && (4096..=(1024 * 1024)).contains(&total_len);
        if can_diff {
            if res.uploaded_snapshot.len() == total_len {
                let Some((dirty_start, dirty_end)) =
                    find_dirty_byte_range(&res.shadow[..total_len], &res.uploaded_snapshot)
                else {
                    return;
                };
                let dirty_slice = &res.shadow[dirty_start..dirty_end];
                upload_buffer_synchronized(dev, res.host_res_id, dirty_start, dirty_slice);
                mirror_buffer_tbo_aliases(
                    dev,
                    res,
                    dirty_start as u32,
                    (dirty_end - dirty_start) as u32,
                );
                res.uploaded_snapshot[dirty_start..dirty_end].copy_from_slice(dirty_slice);
                return;
            }
            upload_buffer_synchronized(dev, res.host_res_id, 0, &res.shadow[..total_len]);
            mirror_buffer_tbo_aliases(dev, res, 0, total_len as u32);
            res.uploaded_snapshot.clear();
            res.uploaded_snapshot.extend_from_slice(&res.shadow[..total_len]);
            return;
        }
        upload_buffer_synchronized(dev, res.host_res_id, 0, &res.shadow[..total_len]);
        mirror_buffer_tbo_aliases(dev, res, 0, total_len as u32);
        return;
    }
    if res.is_emulated_r1() {
        let rp = (res.row_pitch as usize).max(1);
        let dp = res.depth_pitch as usize;
        let depth = res.depth.max(1);
        for z in 0..depth {
            let slice_off = (z as usize).saturating_mul(dp);
            if slice_off >= total_len {
                break;
            }
            unsafe {
                upload_r1_rect_to_r8_host(
                    dev,
                    res.host_res_id,
                    0,
                    z,
                    0,
                    0,
                    res.width.max(1),
                    res.height.max(1),
                    res.shadow.as_ptr().add(slice_off),
                    rp,
                );
            }
        }
        return;
    }
    if res.is_emulated_a8() {
        let rp = (res.row_pitch as usize).max(1);
        let dp = res.depth_pitch as usize;
        let depth = res.depth.max(1);
        for z in 0..depth {
            let slice_off = (z as usize).saturating_mul(dp);
            if slice_off >= total_len {
                break;
            }
            unsafe {
                upload_a8_rect_to_rgba8_host(
                    dev,
                    res.host_res_id,
                    0,
                    z,
                    0,
                    0,
                    res.width.max(1),
                    res.height.max(1),
                    res.shadow.as_ptr().add(slice_off),
                    rp,
                );
            }
        }
        return;
    }

    let _ = dev.flush();

    let host_min_stride = if res.pipe_format.is_block_compressed() {
        res.width
            .div_ceil(4)
            .max(1)
            .saturating_mul(res.pipe_format.bytes_per_pixel().max(1))
    } else {
        res.width
            .max(1)
            .saturating_mul(res.pipe_format.bytes_per_pixel().max(1))
    };
    if res.row_pitch < host_min_stride {
        return;
    }
    let layout = dxgi_format_surface_layout(res.raw_dxgi_format, res.width, res.height);
    let host_num_rows = if layout.is_planar_yuv {
        res.height.max(1)
    } else {
        res.num_rows.max(1)
    };
    let host_depth_pitch = res.row_pitch.saturating_mul(host_num_rows);
    let host_total_len = (host_depth_pitch as usize)
        .saturating_mul(res.depth.max(1) as usize)
        .min(total_len);

    if host_total_len <= MAX_ESCAPE_TRANSFER_BYTES && !layout.is_planar_yuv {
        let box3d = VirtioGpuBox {
            x: 0,
            y: 0,
            z: 0,
            w: res.width.max(1),
            h: res.height.max(1),
            d: res.depth.max(1),
        };
        let _ = escape_transfer_to_host_3d_inplace(
            dev.transport.as_mut(),
            dev.ctx_id,
            res.host_res_id,
            box3d,
            0,
            0,
            res.row_pitch,
            host_depth_pitch,
            res.shadow.escape_slice_mut(host_total_len),
        );
        return;
    }

    {
        let rp = (res.row_pitch as usize).max(1);
        let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / rp).max(1);
        let bh = layout.block_height.max(1);
        let num_rows = host_num_rows as usize;
        let depth = res.depth.max(1);

        for z in 0..depth {
            let slice_base = (z as usize).saturating_mul(res.depth_pitch as usize);
            let mut row = 0usize;
            while row < num_rows {
                let chunk_rows = rows_per_chunk.min(num_rows - row);
                let byte_off = slice_base.saturating_add(row.saturating_mul(rp));
                let byte_len = chunk_rows
                    .saturating_mul(rp)
                    .min(total_len.saturating_sub(byte_off));
                if byte_len == 0 {
                    break;
                }
                let tex_y = (row as u32).saturating_mul(bh);
                let tex_h = if tex_y < res.height {
                    (chunk_rows as u32)
                        .saturating_mul(bh)
                        .min(res.height - tex_y)
                        .max(1)
                } else {
                    1
                };
                let box3d = VirtioGpuBox {
                    x: 0,
                    y: tex_y.min(res.height.saturating_sub(1)),
                    z,
                    w: res.width.max(1),
                    h: tex_h,
                    d: 1,
                };
                let _ = escape_transfer_to_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    res.host_res_id,
                    box3d,
                    if layout.is_planar_yuv { 0 } else { byte_off as u64 },
                    0,
                    res.row_pitch,
                    host_depth_pitch,
                    &res.shadow[byte_off..byte_off + byte_len],
                );
                row += chunk_rows;
            }
        }
    }
}

fn buffer_has_nonzero_pixel(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    let step = (buf.len() / 4096).max(1);
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] != 0 {
            return true;
        }
        i += step;
    }
    false
}

static PROC_DIAG_INFO: OnceLock<(u32, u32)> = OnceLock::new();

#[inline]
fn current_process_diag_info() -> (u32, u32) {
    *PROC_DIAG_INFO.get_or_init(|| {
        let Ok(path) = std::env::current_exe() else {
            return (0, 0);
        };
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return (0, 0);
        };
        let lower = name.to_ascii_lowercase();
        let flag = if lower == "dwm.exe" {
            viogpu_abi::umd_diag_flags::PROC_DWM
        } else if lower == "wudfhost.exe" {
            viogpu_abi::umd_diag_flags::PROC_WUDF
        } else if lower == "logonui.exe" {
            viogpu_abi::umd_diag_flags::PROC_LOGONUI
        } else {
            0
        };
        let b = name.as_bytes();
        let tag = ((b.first().copied().unwrap_or(b' ') as u32) << 24)
            | ((b.get(1).copied().unwrap_or(b' ') as u32) << 16)
            | ((b.get(2).copied().unwrap_or(b' ') as u32) << 8)
            | (b.get(3).copied().unwrap_or(b' ') as u32);
        (flag, tag)
    })
}

fn download_resource_from_host(dev: &mut UmdDevice, res: &mut UmdResource) {
    if res.host_res_id == 0 || res.shadow.is_empty() {
        return;
    }
    let total_len = res.byte_size.min(res.shadow.len());
    if total_len == 0 {
        return;
    }

    // Skip transfer only for process-private resources that have already been downloaded and
    // have no local GPU write/copy since the previous `Map(READ)`. Shared/opened resources
    // (`dwm.exe` -> `RdpIdd.dll`) can be updated by another process at any time.
    if !res.is_opened
        && !res.is_shared
        && res.has_downloaded_once
        && !res.dirty_read_full
        && res.dirty_read_box.is_none()
    {
        return;
    }

    // `controlq` is strictly FIFO: flushing pending `SUBMIT_3D` packets before enqueuing
    // `TransferFromHost3d` guarantees ordering without an extra synchronous `WaitFence` round-trip.
    let _ = dev.flush();

    let mut transfer_failed = false;

    if res.is_emulated_a8() {
        let rp = (res.row_pitch as usize).max(1);
        if res.has_downloaded_once
            && !res.dirty_read_full
            && res.target == PipeTextureTarget::Texture2d
            && res.depth <= 1
        {
            if let Some((x0, y0, x1, y1)) = res.dirty_read_box {
                let w = x1.saturating_sub(x0).max(1);
                let h = y1.saturating_sub(y0).max(1);
                let (failed, _) = unsafe {
                    download_rgba8_rect_to_a8_cpu(
                        dev,
                        res.host_res_id,
                        0,
                        0,
                        x0,
                        y0,
                        w,
                        h,
                        res.shadow.as_mut_ptr(),
                        rp,
                        x0 as usize,
                        y0 as usize,
                        total_len,
                    )
                };
                res.dirty_read_box = None;
                if failed {
                    dev.report_diag(
                        viogpu_abi::umd_diag_flags::MAP_READ_CALLED
                            | viogpu_abi::umd_diag_flags::TRANSFER_FROM_HOST_FAIL,
                        0,
                        0,
                    );
                }
                return;
            }
        }

        let dp = res.depth_pitch as usize;
        let depth = res.depth.max(1);
        for z in 0..depth {
            let slice_off = (z as usize).saturating_mul(dp);
            if slice_off >= total_len {
                break;
            }
            let (failed, _) = unsafe {
                download_rgba8_rect_to_a8_cpu(
                    dev,
                    res.host_res_id,
                    0,
                    z,
                    0,
                    0,
                    res.width.max(1),
                    res.height.max(1),
                    res.shadow.as_mut_ptr().add(slice_off),
                    rp,
                    0,
                    0,
                    total_len.saturating_sub(slice_off),
                )
            };
            if failed {
                transfer_failed = true;
            }
        }
        if !transfer_failed {
            res.has_downloaded_once = true;
            res.dirty_read_full = false;
            res.dirty_read_box = None;
            dev.active_rtvs_dirty_marked = false;
        }
        return;
    }

    // Fast path for partial dirty sub-rect readback (e.g., `RdpIdd.dll` `CopySubresourceRegion`
    // updating a cursor, text caret, button, or dragged window inside a persistent 4K staging
    // texture): read ONLY the dirty bounding box instead of all 33.2 MiB!
    // Never use the partial shortcut on shared/opened surfaces directly mutated by another process.
    if !res.is_opened
        && !res.is_shared
        && res.has_downloaded_once
        && !res.dirty_read_full
        && res.target == PipeTextureTarget::Texture2d
        && !res.pipe_format.is_block_compressed()
        && res.depth <= 1
    {
        if let Some((x0, y0, x1, y1)) = res.dirty_read_box {
            let bpp = res.pipe_format.bytes_per_pixel().max(1);
            let w = x1.saturating_sub(x0).max(1);
            let h = y1.saturating_sub(y0).max(1);
            let rp = (res.row_pitch as usize).max(1);
            if w > (res.width * 3) / 4 {
                // Full-width horizontal strip: stream straight into `res.shadow[y0*rp .. y1*rp]`.
                let byte_off = (y0 as usize).saturating_mul(rp);
                let byte_len = (h as usize)
                    .saturating_mul(rp)
                    .min(total_len.saturating_sub(byte_off));
                if byte_len > 0 && byte_len <= MAX_ESCAPE_TRANSFER_BYTES {
                    let box3d = VirtioGpuBox {
                        x: 0,
                        y: y0,
                        z: 0,
                        w: res.width.max(1),
                        h,
                        d: 1,
                    };
                    if escape_transfer_from_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        res.host_res_id,
                        box3d,
                        byte_off as u64,
                        0,
                        res.row_pitch,
                        res.depth_pitch,
                        &mut res.shadow[byte_off..byte_off + byte_len],
                    )
                    .is_err()
                    {
                        transfer_failed = true;
                    }
                    res.dirty_read_box = None;
                    if transfer_failed {
                        dev.report_diag(
                            viogpu_abi::umd_diag_flags::MAP_READ_CALLED
                                | viogpu_abi::umd_diag_flags::TRANSFER_FROM_HOST_FAIL,
                            0,
                            0,
                        );
                    }
                    return;
                }
            } else {
                // Tight partial box (e.g., 64x64 cursor = 16 KiB): download packed rows with
                // `offset=0, stride=w*bpp` into reusable `dev.pack_scratch` and scatter into `res.shadow`.
                let box_stride = w.saturating_mul(bpp);
                let packed_len = (box_stride as usize).saturating_mul(h as usize);
                if packed_len > 0 && packed_len <= MAX_ESCAPE_TRANSFER_BYTES {
                    let mut packed = core::mem::take(&mut dev.pack_scratch);
                    packed.clear();
                    if packed.capacity() < packed_len {
                        packed.reserve(packed_len);
                    }
                    unsafe {
                        packed.set_len(packed_len);
                    }
                    let box3d = VirtioGpuBox {
                        x: x0,
                        y: y0,
                        z: 0,
                        w,
                        h,
                        d: 1,
                    };
                    let ok = escape_transfer_from_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        res.host_res_id,
                        box3d,
                        0,
                        0,
                        box_stride,
                        packed_len as u32,
                        &mut packed[..packed_len],
                    )
                    .is_ok();
                    if ok {
                        let x_bytes = (x0 as usize).saturating_mul(bpp as usize);
                        let row_bytes = box_stride as usize;
                        for r in 0..(h as usize) {
                            let dst_off = ((y0 as usize) + r)
                                .saturating_mul(rp)
                                .saturating_add(x_bytes);
                            let src_off = r.saturating_mul(row_bytes);
                            if dst_off + row_bytes <= total_len {
                                res.shadow[dst_off..dst_off + row_bytes]
                                    .copy_from_slice(&packed[src_off..src_off + row_bytes]);
                            }
                        }
                        res.dirty_read_box = None;
                        dev.pack_scratch = packed;
                        dev.trim_pack_scratch();
                        return;
                    } else {
                        dev.pack_scratch = packed;
                        dev.trim_pack_scratch();
                        transfer_failed = true;
                    }
                }
            }
        }
    }

    let dl_layout = if res.target != PipeTextureTarget::Buffer {
        Some(dxgi_format_surface_layout(
            res.raw_dxgi_format,
            res.width,
            res.height,
        ))
    } else {
        None
    };
    if let Some(layout) = dl_layout {
        let host_min_stride = if res.pipe_format.is_block_compressed() {
            res.width
                .div_ceil(4)
                .max(1)
                .saturating_mul(res.pipe_format.bytes_per_pixel().max(1))
        } else {
            res.width
                .max(1)
                .saturating_mul(res.pipe_format.bytes_per_pixel().max(1))
        };
        if res.row_pitch < host_min_stride {
            res.has_downloaded_once = true;
            res.dirty_read_full = false;
            res.dirty_read_box = None;
            return;
        }
        let host_num_rows = if layout.is_planar_yuv {
            res.height.max(1)
        } else {
            res.num_rows.max(1)
        };
        let host_depth_pitch = res.row_pitch.saturating_mul(host_num_rows);
        let host_total_len = (host_depth_pitch as usize)
            .saturating_mul(res.depth.max(1) as usize)
            .min(total_len);
        if host_total_len <= MAX_ESCAPE_TRANSFER_BYTES && !layout.is_planar_yuv {
            let box3d = VirtioGpuBox {
                x: 0,
                y: 0,
                z: 0,
                w: res.width.max(1),
                h: res.height.max(1),
                d: res.depth.max(1),
            };
            if escape_transfer_from_host_3d_inplace(
                dev.transport.as_mut(),
                dev.ctx_id,
                res.host_res_id,
                box3d,
                0,
                0,
                res.row_pitch,
                host_depth_pitch,
                res.shadow.escape_slice_mut(host_total_len),
            )
            .is_err()
            {
                transfer_failed = true;
            }
        } else {
            let rp = (res.row_pitch as usize).max(1);
            let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / rp).max(1);
            let bh = layout.block_height.max(1);
            let num_rows = host_num_rows as usize;
            let depth = res.depth.max(1);

            for z in 0..depth {
                let slice_base = (z as usize).saturating_mul(res.depth_pitch as usize);
                let mut row = 0usize;
                while row < num_rows {
                    let chunk_rows = rows_per_chunk.min(num_rows - row);
                    let byte_off = slice_base.saturating_add(row.saturating_mul(rp));
                    let byte_len = chunk_rows
                        .saturating_mul(rp)
                        .min(total_len.saturating_sub(byte_off));
                    if byte_len == 0 {
                        break;
                    }
                    let tex_y = (row as u32).saturating_mul(bh);
                    let tex_h = if tex_y < res.height {
                        (chunk_rows as u32)
                            .saturating_mul(bh)
                            .min(res.height - tex_y)
                            .max(1)
                    } else {
                        1
                    };
                    let box3d = VirtioGpuBox {
                        x: 0,
                        y: tex_y.min(res.height.saturating_sub(1)),
                        z,
                        w: res.width.max(1),
                        h: tex_h,
                        d: 1,
                    };
                    if escape_transfer_from_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        res.host_res_id,
                        box3d,
                        if layout.is_planar_yuv { 0 } else { byte_off as u64 },
                        0,
                        res.row_pitch,
                        host_depth_pitch,
                        &mut res.shadow[byte_off..byte_off + byte_len],
                    )
                    .is_err()
                    {
                        transfer_failed = true;
                    }
                    row += chunk_rows;
                }
            }
        }
    } else if total_len <= MAX_ESCAPE_TRANSFER_BYTES {
        let box3d = VirtioGpuBox {
            x: 0,
            y: 0,
            z: 0,
            w: res.width.max(1),
            h: res.height.max(1),
            d: res.depth.max(1),
        };
        if escape_transfer_from_host_3d_inplace(
            dev.transport.as_mut(),
            dev.ctx_id,
            res.host_res_id,
            box3d,
            0,
            0,
            res.row_pitch,
            res.depth_pitch,
            res.shadow.escape_slice_mut(total_len),
        )
        .is_err()
        {
            transfer_failed = true;
        }
    } else {
        let mut off = 0usize;
        while off < total_len {
            let chunk_len = (total_len - off).min(MAX_ESCAPE_TRANSFER_BYTES);
            let box3d = VirtioGpuBox {
                x: off as u32,
                y: 0,
                z: 0,
                w: chunk_len as u32,
                h: 1,
                d: 1,
            };
            if escape_transfer_from_host_3d(
                dev.transport.as_mut(),
                dev.ctx_id,
                res.host_res_id,
                box3d,
                off as u64,
                0,
                0,
                0,
                &mut res.shadow[off..off + chunk_len],
            )
            .is_err()
            {
                transfer_failed = true;
            }
            off += chunk_len;
        }
    }

    if !transfer_failed {
        res.has_downloaded_once = true;
        res.dirty_read_full = false;
        res.dirty_read_box = None;
        dev.active_rtvs_dirty_marked = false;
    }

    let mut df = viogpu_abi::umd_diag_flags::MAP_READ_CALLED;
    if transfer_failed {
        df |= viogpu_abi::umd_diag_flags::TRANSFER_FROM_HOST_FAIL;
    }
    let need_diag_scan = (dev.reported_diag_flags
        & (viogpu_abi::umd_diag_flags::MAP_READ_NONZERO
            | viogpu_abi::umd_diag_flags::MAP_READ_ALLZERO))
        == 0
        || dev.diag_log_lines < 24;
    if need_diag_scan {
        let nz = buffer_has_nonzero_pixel(&res.shadow[..total_len]);
        if nz {
            df |= viogpu_abi::umd_diag_flags::MAP_READ_NONZERO;
        } else {
            df |= viogpu_abi::umd_diag_flags::MAP_READ_ALLZERO;
        }
        dev.report_diag(df, 0, 0);
        if dev.diag_log_lines < 24 {
            let px0 = if total_len >= 4 {
                u32::from_le_bytes([res.shadow[0], res.shadow[1], res.shadow[2], res.shadow[3]])
            } else {
                0
            };
            let line = format!(
                "MAP c{} r{} {}x{} nz={} px={:08X} f={}",
                dev.ctx_id,
                res.host_res_id,
                res.width,
                res.height,
                u8::from(nz),
                px0,
                u8::from(transfer_failed)
            );
            dev.log_trace(&line);
        }
    } else if transfer_failed {
        dev.report_diag(df, 0, 0);
    }
}

/// Synchronizes rendered host VirGL pixels back into a Windows WDDM Aperture (Segment 1)
/// allocation via `pfnLock2Cb` / `pfnUnlock2Cb` for shared cross-process, Flip-Model
/// (`DXGI_DDI_PRIMARY_OPTIONAL`), and RDP indirect (`DXGI_DDI_PRIMARY_INDIRECT`) surfaces so
/// WARP / DWM / RDP (`RdpIdd.dll`) / GDI consumers always observe live rendered frames.
///
/// Only mandatory hardware scanout primaries (`is_scanout_primary == true`) are skipped,
/// because VirtIO-GPU displays their `host_res_id` directly via `SET_SCANOUT` + `RESOURCE_FLUSH`.
#[inline]
unsafe fn sync_virgl_to_aperture_via_lock2(
    dev: &mut UmdDevice,
    res: &mut UmdResource,
    dirty_y_range: Option<(u32, u32)>,
) {
    sync_virgl_to_aperture_with_box(dev, res, None, dirty_y_range);
}

unsafe fn sync_virgl_to_aperture_with_box(
    dev: &mut UmdDevice,
    res: &mut UmdResource,
    dirty_box: Option<(u32, u32, u32, u32)>,
    dirty_y_range: Option<(u32, u32)>,
) {
    let res_ptr = res as *mut UmdResource;
    dev.dirty_aperture_resources.retain(|&p| p != res_ptr);
    dev.active_rtvs_dirty_marked = false;
    if res.host_res_id == 0
        || res.km_alloc_handle == 0
        || res.is_scanout_primary
        || res.is_opened
        || !res.needs_aperture_sync
        || res.is_dedicated_vram
        || res.byte_size == 0
        || res.target == PipeTextureTarget::Buffer
        || dev.kt_callbacks.is_null()
        || dev.h_rt_device.is_null()
    {
        return;
    }
    let _ = dev.flush();
    let kt = &*dev.kt_callbacks;
    let mut used_lock1 = false;
    let mut lock_data_ptr: PVOID = core::ptr::null_mut();
    let mut last_lock_hr: HRESULT = E_INVALIDARG;

    if let Some(lock2_fn) = kt.pfnLock2Cb {
        let mut lock_req = D3DDDICB_LOCK2 {
            hAllocation: res.km_alloc_handle,
            Flags: 0,
            pData: core::ptr::null_mut(),
        };
        let lock_hr = lock2_fn(dev.h_rt_device, &mut lock_req);
        last_lock_hr = lock_hr;
        if lock_hr == S_OK && !lock_req.pData.is_null() {
            lock_data_ptr = lock_req.pData;
        }
    }
    // WDDM 1.x devices (or legacy DXGI paths) reject `pfnLock2Cb` with `E_INVALIDARG`;
    // fall back seamlessly to `pfnLockCb` / `pfnUnlockCb`.
    if lock_data_ptr.is_null() {
        if let Some(lock1_fn) = kt.pfnLockCb {
            let mut lock1 = D3DDDICB_LOCK {
                hAllocation: res.km_alloc_handle,
                PrivateDriverData: 0,
                NumPages: 0,
                pPages: core::ptr::null(),
                pData: core::ptr::null_mut(),
                Flags: 0,
                GpuVirtualAddress: 0,
            };
            let lock_hr = lock1_fn(dev.h_rt_device, (&mut lock1 as *mut D3DDDICB_LOCK) as PVOID);
            if lock_hr == S_OK && !lock1.pData.is_null() {
                lock_data_ptr = lock1.pData;
                used_lock1 = true;
            } else if last_lock_hr == S_OK {
                last_lock_hr = lock_hr;
            }
        }
    }
    if lock_data_ptr.is_null() {
        dev.report_diag(
            viogpu_abi::umd_diag_flags::LOCK2_FAIL,
            if last_lock_hr != S_OK {
                last_lock_hr as u32
            } else {
                0xDEAD_0002
            },
            0,
        );
        if dev.diag_log_lines < 24 {
            let line = format!(
                "LCK_F c{} r{} km={:X} {}x{} p={} s={} hr={:08X}",
                dev.ctx_id,
                res.host_res_id,
                res.km_alloc_handle,
                res.width,
                res.height,
                u8::from(res.is_present),
                u8::from(res.is_shared),
                last_lock_hr as u32
            );
            dev.log_trace(&line);
        }
        return;
    }

    let dst_ptr = lock_data_ptr as *mut u8;
    let total_len = res.byte_size;
    let layout = dxgi_format_surface_layout(res.raw_dxgi_format, res.width, res.height);
    let rp = (res.row_pitch as usize).max(1);
    let bh = layout.block_height.max(1);
    let num_rows = res.num_rows.max(1) as usize;
    let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / rp).max(1);

    // On the very first Aperture sync of any swapchain/shared surface, always sync the full
    // surface height so partial `pDirtyRects` never leave uninitialized black bands behind.
    let effective_dirty_box = if res.aperture_synced_once
        && res.target == PipeTextureTarget::Texture2d
        && !res.pipe_format.is_block_compressed()
        && res.depth <= 1
    {
        dirty_box
    } else {
        None
    };

    let mut transfer_failed = false;
    let mut saw_nonzero = false;
    let mut used_tight_box = false;

    if res.is_emulated_a8() {
        let (rx0, ry0, rw, rh) = if let Some((x0, y0, x1, y1)) = effective_dirty_box {
            (
                x0.min(res.width.saturating_sub(1)),
                y0.min(res.height.saturating_sub(1)),
                x1.saturating_sub(x0).max(1),
                y1.saturating_sub(y0).max(1),
            )
        } else if res.aperture_synced_once {
            if let Some((y0, y1)) = dirty_y_range {
                let cy0 = y0.min(res.height.saturating_sub(1));
                let cy1 = y1.min(res.height).max(cy0.saturating_add(1));
                (0, cy0, res.width.max(1), cy1.saturating_sub(cy0))
            } else {
                (0, 0, res.width.max(1), res.height.max(1))
            }
        } else {
            (0, 0, res.width.max(1), res.height.max(1))
        };
        let (failed, nz) = download_rgba8_rect_to_a8_cpu(
            dev,
            res.host_res_id,
            0,
            0,
            rx0,
            ry0,
            rw,
            rh,
            dst_ptr,
            rp,
            rx0 as usize,
            ry0 as usize,
            total_len,
        );
        transfer_failed = failed;
        saw_nonzero = nz;
        used_tight_box = true;
    }

    // Fast path for tight partial dirty rects (e.g., cursor, caret, button hover, scrollbar,
    // small window update on 4K RDP): read ONLY the tight packed bounding box into reusable
    // `dev.pack_scratch` and scatter each row directly into the locked Aperture mapping.
    if !used_tight_box {
    if let Some((x0, y0, x1, y1)) = effective_dirty_box {
        let bpp = res.pipe_format.bytes_per_pixel().max(1);
        let box_w = x1.saturating_sub(x0).max(1);
        if box_w <= (res.width * 3) / 4 {
            let box_stride = box_w.saturating_mul(bpp);
            let rows_per_box_chunk = (MAX_ESCAPE_TRANSFER_BYTES / (box_stride as usize).max(1)).max(1);
            let mut cur_y = y0;
            while cur_y < y1 {
                let chunk_h = (rows_per_box_chunk as u32).min(y1 - cur_y).max(1);
                let packed_len = (box_stride as usize).saturating_mul(chunk_h as usize);
                if packed_len == 0 {
                    break;
                }
                if dev.pack_scratch.len() < packed_len {
                    dev.pack_scratch.resize(packed_len, 0);
                }
                let box3d = VirtioGpuBox {
                    x: x0.min(res.width.saturating_sub(1)),
                    y: cur_y.min(res.height.saturating_sub(1)),
                    z: 0,
                    w: box_w,
                    h: chunk_h,
                    d: 1,
                };
                if escape_transfer_from_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    res.host_res_id,
                    box3d,
                    0,
                    0,
                    box_stride,
                    packed_len as u32,
                    &mut dev.pack_scratch[..packed_len],
                )
                .is_err()
                {
                    transfer_failed = true;
                } else {
                    if !saw_nonzero && buffer_has_nonzero_pixel(&dev.pack_scratch[..packed_len]) {
                        saw_nonzero = true;
                    }
                    let x_byte = (x0 as usize).saturating_mul(bpp as usize);
                    let row_copy_bytes = box_stride as usize;
                    for ry in 0..(chunk_h as usize) {
                        let src_off = ry.saturating_mul(row_copy_bytes);
                        let dst_off = ((cur_y as usize) + ry)
                            .saturating_mul(rp)
                            .saturating_add(x_byte);
                        if dst_off + row_copy_bytes <= total_len {
                            core::ptr::copy_nonoverlapping(
                                dev.pack_scratch.as_ptr().add(src_off),
                                dst_ptr.add(dst_off),
                                row_copy_bytes,
                            );
                        }
                    }
                }
                cur_y += chunk_h;
            }
            used_tight_box = true;
        }
    }
    }

    if !used_tight_box {
        let effective_dirty_y = if res.aperture_synced_once {
            dirty_y_range.or_else(|| effective_dirty_box.map(|(_, y0, _, y1)| (y0, y1)))
        } else {
            None
        };

        let (start_row, end_row) = if let Some((y0, y1)) = effective_dirty_y {
            let r0 = ((y0 / bh) as usize).min(num_rows);
            let r1 = (y1.div_ceil(bh) as usize).min(num_rows);
            if r1 > r0 {
                (r0, r1)
            } else {
                (0, num_rows)
            }
        } else {
            (0, num_rows)
        };

        let mut row = start_row;
        while row < end_row {
            let chunk_rows = rows_per_chunk.min(end_row - row);
            let byte_off = row.saturating_mul(rp);
            let byte_len = chunk_rows
                .saturating_mul(rp)
                .min(total_len.saturating_sub(byte_off));
            if byte_len == 0 {
                break;
            }
            let tex_y = (row as u32).saturating_mul(bh);
            let tex_h = if tex_y < res.height {
                (chunk_rows as u32)
                    .saturating_mul(bh)
                    .min(res.height - tex_y)
                    .max(1)
            } else {
                1
            };
            let box3d = VirtioGpuBox {
                x: 0,
                y: tex_y.min(res.height.saturating_sub(1)),
                z: 0,
                w: res.width.max(1),
                h: tex_h,
                d: 1,
            };
            let dst_slice = core::slice::from_raw_parts_mut(dst_ptr.add(byte_off), byte_len);
            if escape_transfer_from_host_3d(
                dev.transport.as_mut(),
                dev.ctx_id,
                res.host_res_id,
                box3d,
                byte_off as u64,
                0,
                res.row_pitch,
                res.depth_pitch,
                dst_slice,
            )
            .is_err()
            {
                transfer_failed = true;
            } else if !saw_nonzero && buffer_has_nonzero_pixel(dst_slice) {
                saw_nonzero = true;
            }
            row += chunk_rows;
        }
    }

    let px0 = if total_len >= 4 {
        core::ptr::read_unaligned(dst_ptr as *const u32)
    } else {
        0
    };
    if used_lock1 {
        if let Some(unlock1_fn) = kt.pfnUnlockCb {
            let handles = [res.km_alloc_handle];
            let mut unlock1 = D3DDDICB_UNLOCK {
                NumAllocations: 1,
                phAllocations: handles.as_ptr(),
            };
            let _ = unlock1_fn(
                dev.h_rt_device,
                (&mut unlock1 as *mut D3DDDICB_UNLOCK) as PVOID,
            );
        }
    } else if let Some(unlock2_fn) = kt.pfnUnlock2Cb {
        let unlock_req = D3DDDICB_UNLOCK2 {
            hAllocation: res.km_alloc_handle,
        };
        let _ = unlock2_fn(dev.h_rt_device, &unlock_req);
    }
    res.aperture_synced_once = true;
    res.dirty_aperture_full = false;
    res.dirty_aperture_box = None;
    let mut df = viogpu_abi::umd_diag_flags::LOCK2_OK;
    if transfer_failed {
        df |= viogpu_abi::umd_diag_flags::TRANSFER_FROM_HOST_FAIL;
    }
    if saw_nonzero {
        df |= viogpu_abi::umd_diag_flags::LOCK2_SYNC_NONZERO;
    } else {
        df |= viogpu_abi::umd_diag_flags::LOCK2_SYNC_ALLZERO;
    }
    dev.report_diag(df, 0, 0);
    if dev.diag_log_lines < 24 {
        let line = format!(
            "LCK c{} r{} km={:X} {}x{} nz={} px={:08X} f={}",
            dev.ctx_id,
            res.host_res_id,
            res.km_alloc_handle,
            res.width,
            res.height,
            u8::from(saw_nonzero),
            px0,
            u8::from(transfer_failed)
        );
        dev.log_trace(&line);
    }
}

#[inline]
unsafe fn mark_resource_dirty_for_aperture(dev: &mut UmdDevice, res_ptr: *mut UmdResource) {
    if res_ptr.is_null() {
        return;
    }
    let res = &mut *res_ptr;
    res.mark_dirty_read_full();
    res.mark_dirty_aperture_full();
    if res.host_res_id != 0
        && res.km_alloc_handle != 0
        && !res.is_scanout_primary
        && !res.is_opened
        && res.needs_aperture_sync
        && !res.is_dedicated_vram
        && res.target != PipeTextureTarget::Buffer
        && !dev.dirty_aperture_resources.contains(&res_ptr)
    {
        dev.dirty_aperture_resources.push(res_ptr);
    }
}

#[inline]
unsafe fn mark_active_rtvs_dirty_for_aperture(dev: &mut UmdDevice) {
    if dev.active_rtvs_dirty_marked || dev.active_rtv_ptr_count == 0 {
        return;
    }
    dev.active_rtvs_dirty_marked = true;
    let cnt = dev.active_rtv_ptr_count;
    let ptrs = dev.active_rtv_ptrs;
    for &p in &ptrs[..cnt] {
        mark_resource_dirty_for_aperture(dev, p);
    }
}

/// Flushes VirGL commands and synchronizes any dirty shared/present Aperture surfaces so
/// `IDXGIKeyedMutex::ReleaseSync()`, DComp, WARP DWM, and `RdpIdd.dll` observe fresh pixels.
unsafe fn flush_and_sync_dirty_aperture(dev: &mut UmdDevice) {
    let _ = dev.flush();
    if dev.dirty_aperture_resources.is_empty() {
        return;
    }
    let pending: Vec<*mut UmdResource> = core::mem::take(&mut dev.dirty_aperture_resources);
    for res_ptr in pending {
        if !res_ptr.is_null() {
            let res = &mut *res_ptr;
            if res.aperture_synced_once
                && !res.dirty_aperture_full
                && res.dirty_aperture_box.is_none()
            {
                continue;
            }
            let dirty_box = if !res.dirty_aperture_full {
                res.dirty_aperture_box
            } else {
                None
            };
            sync_virgl_to_aperture_with_box(dev, res, dirty_box, None);
        }
    }
}

// ---------------------------------------------------------------------------
// Official WDDM D3D10.2 / D3D11 UMD FFI Callback Entry Points
// ---------------------------------------------------------------------------

static UMD_TRACE_ENABLED: OnceLock<bool> = OnceLock::new();

#[inline]
fn umd_trace_enabled() -> bool {
    *UMD_TRACE_ENABLED.get_or_init(|| {
        std::env::var("VIOGPU_UMD_TRACE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

#[inline]
fn should_enable_virgl_d3d11_for_process() -> bool {
    // Enabled uniformly for ALL Windows processes (Direct2D, DirectWrite, XAML, DWM,
    // browsers, UWP apps, 3D games, and benchmarks). Only `VIOGPU_DISABLE_D3D11_UMD=1`
    // remains as an explicit diagnostic kill switch.
    let disabled = std::env::var("VIOGPU_DISABLE_D3D11_UMD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    !disabled
}

pub unsafe fn open_adapter_10_2(args: *mut D3D10DDIARG_OPENADAPTER) -> HRESULT {
    if args.is_null() || (*args).pAdapterFuncs_2.is_null() {
        return E_INVALIDARG;
    }

    if umd_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] OpenAdapter10_2: Interface=0x{:08X} Version=0x{:08X} cbs={:p}",
            (*args).Interface,
            (*args).Version,
            (*args).pAdapterCallbacks
        );
    }

    if !(*args).pAdapterCallbacks.is_null() {
        if !should_enable_virgl_d3d11_for_process() {
            return DXGI_ERROR_UNSUPPORTED;
        }
        // Prefer the runtime's own `pfnQueryAdapterInfoCb` (sandbox/DWM/AppContainer safe and fast),
        // falling back to D3DKMT only if the callback pointer is absent.
        let mut has_virgl = false;
        let cbs = &*(*args).pAdapterCallbacks;
        if let Some(qcb) = cbs.pfnQueryAdapterInfoCb {
            let mut caps: viogpu_abi::ViogpuEscapeAdapterCaps = core::mem::zeroed();
            let mut qinfo = D3DDDICB_QUERYADAPTERINFO {
                pPrivateDriverData: (&mut caps as *mut viogpu_abi::ViogpuEscapeAdapterCaps) as PVOID,
                PrivateDriverDataSize: size_of::<viogpu_abi::ViogpuEscapeAdapterCaps>() as UINT,
            };
            if qcb((*args).hRTAdapter.handle, &mut qinfo) == S_OK {
                has_virgl = (caps.cap_flags & viogpu_abi::adapter_cap_flags::VIRGL_3D) != 0;
            }
        } else {
            has_virgl = D3dkmtTransport::open_first_viogpu()
                .map(|(_, caps)| (caps.cap_flags & viogpu_abi::adapter_cap_flags::VIRGL_3D) != 0)
                .unwrap_or(false);
        }
        if !has_virgl {
            return DXGI_ERROR_UNSUPPORTED;
        }
    }

    let adapter = Box::new(UmdAdapter {
        h_rt_adapter: (*args).hRTAdapter,
        interface_version: (*args).Interface,
        runtime_version: (*args).Version,
        callbacks: (*args).pAdapterCallbacks,
    });

    (*args).hAdapter = D3D10DDI_HADAPTER {
        pDrvPrivate: Box::into_raw(adapter) as PVOID,
    };

    let funcs = &mut *(*args).pAdapterFuncs_2;
    funcs.pfnCalcPrivateDeviceSize = Some(umd_calc_private_device_size);
    funcs.pfnCreateDevice = Some(umd_create_device);
    funcs.pfnCloseAdapter = Some(umd_close_adapter);
    funcs.pfnGetSupportedVersions = Some(umd_get_supported_versions);
    funcs.pfnGetCaps = Some(umd_get_caps);

    S_OK
}

unsafe extern "system" fn umd_calc_private_device_size(
    _adapter: D3D10DDI_HADAPTER,
    _args: *const D3D10DDIARG_CALCPRIVATEDEVICESIZE,
) -> SIZE_T {
    size_of::<*mut UmdDevice>()
}

const SUPPORTED_DDI_VERSIONS: [u64; 4] = [
    D3DWDDM2_0_DDI_SUPPORTED,
    D3DWDDM1_3_DDI_SUPPORTED,
    D3D11_1_DDI_SUPPORTED,
    D3D11_0_DDI_SUPPORTED,
];

unsafe extern "system" fn umd_get_supported_versions(
    _adapter: D3D10DDI_HADAPTER,
    entries: *mut u32,
    versions: *mut u64,
) -> HRESULT {
    if entries.is_null() {
        return E_INVALIDARG;
    }
    if versions.is_null() {
        *entries = SUPPORTED_DDI_VERSIONS.len() as u32;
        return S_OK;
    }
    let count = (*entries as usize).min(SUPPORTED_DDI_VERSIONS.len());
    for i in 0..count {
        *versions.add(i) = SUPPORTED_DDI_VERSIONS[i];
    }
    *entries = count as u32;
    S_OK
}

unsafe extern "system" fn umd_get_caps(
    _adapter: D3D10DDI_HADAPTER,
    args: *const D3D10_2DDIARG_GETCAPS,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let q = &*args;
    if umd_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] GetCaps: Type={} DataSize={}",
            q.Type, q.DataSize
        );
    }
    if !q.pData.is_null() && q.DataSize > 0 {
        let data_size = q.DataSize as usize;
        core::ptr::write_bytes(q.pData as *mut u8, 0, data_size);
        match q.Type {
            D3D11DDICAPS_3DPIPELINESUPPORT if data_size >= 4 => {
                *(q.pData as *mut u32) = D3D11DDI_3DPIPELINELEVEL_10_0_BIT
                    | D3D11DDI_3DPIPELINELEVEL_10_1_BIT
                    | D3D11DDI_3DPIPELINELEVEL_11_0_BIT
                    | D3D11_1DDI_3DPIPELINELEVEL_11_1_BIT
                    | D3D11_1DDI_3DPIPELINELEVEL_9_1_BIT
                    | D3D11_1DDI_3DPIPELINELEVEL_9_2_BIT
                    | D3D11_1DDI_3DPIPELINELEVEL_9_3_BIT;
            }
            D3D11DDICAPS_SHADER if data_size >= 4 => {
                *(q.pData as *mut u32) =
                    D3D11DDICAPS_SHADER_COMPUTE_PLUS_RAW_AND_STRUCTURED_BUFFERS_IN_SHADER_4_X;
            }
            D3D11DDICAPS_THREADING if data_size >= 4 => {
                *(q.pData as *mut u32) = 0; // Single-threaded immediate context
            }
            D3D11_1DDICAPS_D3D11_OPTIONS
                if data_size >= size_of::<D3D11_1DDI_D3D11_OPTIONS_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3D11_1DDI_D3D11_OPTIONS_DATA);
                // Mandatory for D3D11 Feature Level 11.1 (`d3d11.dll` returns DXGI_ERROR_DRIVER_INTERNAL_ERROR
                // 0x887A0020 from D3D11CreateDevice if OutputMergerLogicOp == 0 on an FL 11.1 UMD).
                out.OutputMergerLogicOp = 1;
                out.AssignDebugBinarySupport = 0;
            }
            D3D11_1DDICAPS_ARCHITECTURE_INFO
                if data_size >= size_of::<D3D11_1DDI_ARCHITECTURE_INFO_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3D11_1DDI_ARCHITECTURE_INFO_DATA);
                out.TileBasedDeferredRenderer = 0;
            }
            D3D11_1DDICAPS_SHADER_MIN_PRECISION_SUPPORT
                if data_size >= size_of::<D3D11_DDI_SHADER_MIN_PRECISION_SUPPORT_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3D11_DDI_SHADER_MIN_PRECISION_SUPPORT_DATA);
                out.PixelShaderMinPrecision = 0;
                out.AllOtherStagesMinPrecision = 0;
            }
            D3DWDDM1_3DDICAPS_D3D11_OPTIONS1
                if data_size >= size_of::<D3DWDDM1_3DDI_D3D11_OPTIONS_DATA1>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM1_3DDI_D3D11_OPTIONS_DATA1);
                out.TiledResourcesSupportFlags = 0;
            }
            D3DWDDM1_3DDICAPS_MARKER if data_size >= 4 => {
                *(q.pData as *mut u32) = 0; // D3DWDDM1_3DDI_MARKER_TYPE_NONE
            }
            D3DWDDM2_0DDICAPS_D3D11_OPTIONS2
                if data_size >= size_of::<D3DWDDM2_0DDI_D3D11_OPTIONS2_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM2_0DDI_D3D11_OPTIONS2_DATA);
                out.ConservativeRasterizationTier = 0;
            }
            D3DWDDM2_0DDICAPS_MEMORY_ARCHITECTURE
                if data_size >= size_of::<D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS);
                out.UMA = 0;
                out.CacheCoherent = 1;
            }
            D3DWDDM2_0DDICAPS_TEXTURE_LAYOUT | D3DWDDM2_0DDICAPS_TEXTURE_LAYOUT1
                if q.pInfo.is_null()
                    && data_size >= size_of::<D3DWDDM2_0DDI_TEXTURE_LAYOUT_CAPS>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM2_0DDI_TEXTURE_LAYOUT_CAPS);
                out.DeviceDependentLayoutCount = 0;
                out.DeviceDependentSwizzleCount = 0;
                out.Supports64KStandardSwizzle = 0;
            }
            D3DWDDM2_0DDICAPS_D3D11_OPTIONS3
                if data_size >= size_of::<D3DWDDM2_0DDI_D3D11_OPTIONS3_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM2_0DDI_D3D11_OPTIONS3_DATA);
                out.VPAndRTArrayIndexFromAnyShaderFeedingRasterizer = 0;
            }
            D3DWDDM2_0DDICAPS_GPUVA_CAPS
                if data_size >= size_of::<D3DWDDM2_0DDI_GPUVA_CAPS_DATA>() =>
            {
                let out = &mut *(q.pData as *mut D3DWDDM2_0DDI_GPUVA_CAPS_DATA);
                out.MaxGPUVirtualAddressBitsPerResource = 39;
            }
            _ => {}
        }
    }
    S_OK
}

unsafe extern "system" fn umd_close_adapter(adapter: D3D10DDI_HADAPTER) -> HRESULT {
    if !adapter.pDrvPrivate.is_null() {
        let _ = Box::from_raw(adapter.pDrvPrivate as *mut UmdAdapter);
    }
    S_OK
}

unsafe extern "system" fn umd_create_device(
    adapter: D3D10DDI_HADAPTER,
    args: *mut D3D10DDIARG_CREATEDEVICE,
) -> HRESULT {
    if args.is_null() || (*args).hDrvDevice.pDrvPrivate.is_null() || (*args).p11DeviceFuncs.is_null()
    {
        return E_INVALIDARG;
    }
    if umd_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] CreateDevice: Interface=0x{:08X} Version=0x{:08X} Flags=0x{:08X} dxgi={:p}",
            (*args).Interface,
            (*args).Version,
            (*args).Flags,
            (*args).DXGIBaseDDI.pDXGIDDIBaseFunctions
        );
    }

    let h_rt_adapter = if !adapter.pDrvPrivate.is_null() {
        (*(adapter.pDrvPrivate as *const UmdAdapter))
            .h_rt_adapter
            .handle
    } else {
        core::ptr::null_mut()
    };

    let transport = Box::new(WddmCallbackTransport::new(
        h_rt_adapter,
        (*args).hRTDevice.handle,
        (*args).pKTCallbacks,
    ));

    let iface = (*args).Interface;
    let build = (*args).Version >> 16;

    let mut dev = match UmdDevice::new(transport) {
        Ok(d) => Box::new(d),
        Err(_) => {
            // Fall back to an offline device context (ctx_id = 0) if runtime callbacks are stubbed
            Box::new(UmdDevice {
                transport: Box::new(WddmCallbackTransport::new(
                    h_rt_adapter,
                    (*args).hRTDevice.handle,
                    (*args).pKTCallbacks,
                )),
                interface_version: iface,
                build_version: build,
                h_rt_device: core::ptr::null_mut(),
                h_rt_core_layer: D3D10DDI_HRTCORELAYER {
                    handle: core::ptr::null_mut(),
                },
                pfn_set_error_cb: None,
                kt_callbacks: core::ptr::null(),
                dxgi_callbacks: core::ptr::null(),
                h_kmt_context: core::ptr::null_mut(),
                h_paging_queue: 0,
                h_paging_sync_object: 0,
                paging_fence_va: core::ptr::null(),
                pending_paging_fence: 0,
                waited_paging_fence: 0,
                cmd_buf_alloc: 0,
                cmd_buf_gpu_va: 0,
                ctx_id: 0,
                sub_ctx_id: 1,
                host_max_samples: 4,
                encoder: VirglEncoder::new(),
                flush_scratch: Vec::new(),
                pack_scratch: Vec::new(),
                next_obj_handle: 1,
                current_topology: PipePrimType::Triangles,
                current_vertices_per_patch: 0,
                current_index_size: 4,
                bound_ib_res: 0,
                bound_ib_base_offset: 0,
                bound_ib_effective_offset: 0,
                ib_bound_once: false,
                active_rtv_handles: Vec::with_capacity(8),
                active_dsv_handle: 0,
                fb_state_bound: false,
                active_rtv_ptrs: [core::ptr::null_mut(); 8],
                active_rtv_ptr_count: 0,
                active_rtvs_dirty_marked: false,
                active_scissors: [VirglScissor {
                    minx: 0,
                    miny: 0,
                    maxx: 0,
                    maxy: 0,
                }; 16],
                active_scissor_count: 0,
                bound_viewports: [VirglViewport {
                    scale: [0.0; 3],
                    translate: [0.0; 3],
                }; 16],
                bound_vp_count: 0,
                bound_blend_handle: 0,
                bound_blend_color_bits: [0; 4],
                bound_blend_color_valid: false,
                bound_sample_mask: 0xFFFF_FFFF,
                bound_rs_handle: 0,
                emitted_rs_handle: 0,
                bound_dsa_handle: 0,
                bound_stencil_ref: 0,
                bound_stencil_ref_valid: false,
                bound_input_layout: 0,
                bound_vbs: [VirglVertexBuffer {
                    stride: 0,
                    offset: 0,
                    res_handle: 0,
                }; 16],
                bound_vb_count: 0,
                emitted_vbs: [VirglVertexBuffer {
                    stride: 0,
                    offset: 0,
                    res_handle: 0,
                }; 32],
                emitted_vb_count: 0,
                vbs_dirty: false,
                input_layouts: FastU32Map::default(),
                active_shaders: [0u32; 6],
                bound_ubs: [[(0, 0, 0); 16]; 6],
                bound_srvs: [[0; 32]; 6],
                emitted_srvs: [[0; 32]; 6],
                emitted_srv_counts: [0; 6],
                bound_samplers: [[0u32; 16]; 6],
                emitted_samplers: [[0u32; 16]; 6],
                emitted_sampler_counts: [0; 6],
                samplers_dirty: [false; 6],
                shader_sampler_pairs: FastU32Map::default(),
                shader_clip_masks: FastU32Map::default(),
                shader_cs_block_sizes: FastU32Map::default(),
                marker_mode: 0,
                hw_protection_enabled: false,
                shaders: FastU32Map::default(),
                surfaces: FastU32Map::default(),
                rtv_resources: FastU32Map::default(),
                rtv_metas: FastU32Map::default(),
                dsv_metas: FastU32Map::default(),
                dirty_aperture_resources: Vec::new(),
                srv_metas: FastU32Map::default(),
                uav_metas: FastU32Map::default(),
                bound_uav_bufs: [[0; 16]; 6],
                bound_uav_imgs: [[0; 16]; 6],
                queries: FastU32Map::default(),
                resources: Vec::new(),
                last_submitted_fence: 0,
                reported_diag_flags: 0,
                reported_diag_err: 0,
                default_blend_handle: 0,
                default_rs_handle: 0,
                scissor_rs_handle: 0,
                default_dsa_handle: 0,
                rs_scissor_enabled: FastU32Map::default(),
                rs_states: FastU32Map::default(),
                rs_clip_variants: Vec::new(),
                last_vp_wh: (0, 0),
                diag_log_lines: 0,
                upload_rings: [0, 0],
                upload_ring_fences: [0, 0],
                upload_ring_active: 0,
                upload_ring_cursor: 0,
            })
        }
    };

    dev.interface_version = iface;
    dev.build_version = build;
    dev.h_rt_device = (*args).hRTDevice.handle;
    dev.h_rt_core_layer = (*args).hRTCoreLayer;
    if !(*args).p11UMCallbacks.is_null() {
        // Offset 0 of `D3D10DDI_CORELAYER_DEVICECALLBACKS` (and all D3D11 versions) is `pfnSetErrorCb`.
        dev.pfn_set_error_cb = core::ptr::read_unaligned(
            (*args).p11UMCallbacks
                as *const Option<unsafe extern "system" fn(D3D10DDI_HRTCORELAYER, HRESULT)>,
        );
    }
    dev.kt_callbacks = (*args).pKTCallbacks;
    dev.dxgi_callbacks = (*args).DXGIBaseDDI.pDXGIBaseCallbacks;

    if dev.ctx_id != 0 {
        dev.report_diag(
            viogpu_abi::umd_diag_flags::OPEN_ADAPTER_OK
                | viogpu_abi::umd_diag_flags::CREATE_DEV_OK,
            0,
            1,
        );
        let pname = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "?".to_string());
        let line = format!("DEV {pname} c{} if={:X}", dev.ctx_id, iface);
        dev.log_trace(&line);
    } else {
        dev.report_diag(
            viogpu_abi::umd_diag_flags::OPEN_ADAPTER_OK
                | viogpu_abi::umd_diag_flags::CREATE_DEV_OFFLINE_CTX0,
            0xDEAD_0001,
            1,
        );
    }

    // Initialize WDDM 2.0 paging queue & virtual context (or legacy WDDM 1.x context) on Node 0
    // so `pfnMakeResidentCb`, `pfnMapGpuVirtualAddressCb`, and `pfnPresentCb` work end-to-end.
    if !dev.kt_callbacks.is_null() && !dev.h_rt_device.is_null() {
        let kt = &*dev.kt_callbacks;
        if iface >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
            if let Some(create_pq) = kt.pfnCreatePagingQueueCb {
                let mut pq: D3DDDICB_CREATEPAGINGQUEUE = core::mem::zeroed();
                pq.Priority = 0; // D3DDDI_PAGINGQUEUE_PRIORITY_NORMAL
                pq.PhysicalAdapterIndex = 0;
                if create_pq(dev.h_rt_device, &mut pq) == S_OK && pq.hPagingQueue != 0 {
                    dev.h_paging_queue = pq.hPagingQueue;
                    dev.h_paging_sync_object = pq.hSyncObject;
                    dev.paging_fence_va = pq.FenceValueCPUVirtualAddress as *const u64;
                }
            }
            if let Some(create_ctx_v) = kt.pfnCreateContextVirtualCb {
                let mut ctx_v: D3DDDICB_CREATECONTEXTVIRTUAL = core::mem::zeroed();
                ctx_v.NodeOrdinal = 0;
                ctx_v.EngineAffinity = 1;
                let hr = create_ctx_v(dev.h_rt_device, &mut ctx_v);
                if hr == S_OK && !ctx_v.hContext.is_null() {
                    dev.h_kmt_context = ctx_v.hContext;
                }
            }
            // Allocate & map a 4 KiB WDDM 2.0 command buffer in Aperture Segment 1 so
            // `pfnSubmitCommandCb` submits a valid GPU VA packet on every 3D flush.
            if !dev.h_kmt_context.is_null() && dev.h_paging_queue != 0 {
                if let Some(alloc_cb_fn) = kt.pfnAllocateCb {
                    let mut cmd_priv = viogpu_abi::ViogpuAllocationPrivateData {
                        magic: viogpu_abi::VIOGPU_ABI_MAGIC,
                        version: viogpu_abi::VIOGPU_ABI_VERSION,
                        flags: 0,
                        target: PipeTextureTarget::Buffer as u32,
                        pipe_format: PipeFormat::R8Unorm as u32,
                        bind_flags: PipeBindFlags::CUSTOM,
                        width: 4096,
                        height: 1,
                        depth: 1,
                        array_size: 1,
                        mip_levels: 1,
                        sample_count: 0,
                        pitch: 4096,
                        is_primary: 0,
                        is_3d: 0,
                        is_blob: 0,
                        blob_mem: 0,
                        blob_flags: 0,
                        blob_id: 0,
                        byte_size: 4096,
                        host_res_id: 0,
                        ctx_id: dev.ctx_id,
                    };
                    let mut alloc_info: D3DDDI_ALLOCATIONINFO2 = core::mem::zeroed();
                    alloc_info.pPrivateDriverData =
                        (&mut cmd_priv as *mut viogpu_abi::ViogpuAllocationPrivateData) as PVOID;
                    alloc_info.PrivateDriverDataSize =
                        size_of::<viogpu_abi::ViogpuAllocationPrivateData>() as UINT;
                    let mut alloc_cb = D3DDDICB_ALLOCATE {
                        pPrivateDriverData: core::ptr::null(),
                        PrivateDriverDataSize: 0,
                        hResource: core::ptr::null_mut(),
                        hKMResource: 0,
                        NumAllocations: 1,
                        pAllocationInfo: (&mut alloc_info as *mut D3DDDI_ALLOCATIONINFO2)
                            as *mut D3DDDI_ALLOCATIONINFO,
                    };
                    if alloc_cb_fn(dev.h_rt_device, &mut alloc_cb) == S_OK
                        && alloc_info.hAllocation != 0
                    {
                        dev.cmd_buf_alloc = alloc_info.hAllocation;
                        if let Some(map_va) = kt.pfnMapGpuVirtualAddressCb {
                            let mut map_req = D3DDDI_MAPGPUVIRTUALADDRESS {
                                hPagingQueue: dev.h_paging_queue,
                                BaseAddress: 0,
                                MinimumAddress: 0,
                                MaximumAddress: 0,
                                hAllocation: dev.cmd_buf_alloc,
                                OffsetInPages: 0,
                                SizeInPages: 1,
                                Protection: 1,
                                DriverProtection: 0,
                                Reserved0: 0,
                                Reserved1: 0,
                                VirtualAddress: 0,
                                PagingFenceValue: 0,
                            };
                            let mhr = map_va(dev.h_rt_device, &mut map_req);
                            // `d3d11.dll` translates `STATUS_PENDING` (0x103) to `E_PENDING` (0x8000000A).
                            if (mhr == S_OK
                                || mhr == 0x0000_0103
                                || mhr == (0x8000_000Au32 as i32))
                                && map_req.VirtualAddress != 0
                            {
                                dev.cmd_buf_gpu_va = map_req.VirtualAddress;
                                if mhr != S_OK && map_req.PagingFenceValue != 0 {
                                    dev.note_paging_fence(map_req.PagingFenceValue);
                                }
                            }
                        }
                        if let Some(make_res) = kt.pfnMakeResidentCb {
                            let handles = [dev.cmd_buf_alloc];
                            let mut mr = D3DDDI_MAKERESIDENT {
                                hPagingQueue: dev.h_paging_queue,
                                NumAllocations: 1,
                                AllocationList: handles.as_ptr(),
                                PriorityList: core::ptr::null(),
                                Flags: 0,
                                PagingFenceValue: 0,
                                NumBytesToTrim: 0,
                            };
                            let rhr = make_res(dev.h_rt_device, &mut mr);
                            if (rhr == 0x0000_0103 || rhr == (0x8000_000Au32 as i32))
                                && mr.PagingFenceValue != 0
                            {
                                dev.note_paging_fence(mr.PagingFenceValue);
                            }
                        }
                    }
                }
            }
            if umd_trace_enabled() {
                eprintln!(
                    "[viogpu3d_umd] WDDM2 init: pq=0x{:X} ctx={:p} cmd_alloc=0x{:X} cmd_va=0x{:X}",
                    dev.h_paging_queue, dev.h_kmt_context, dev.cmd_buf_alloc, dev.cmd_buf_gpu_va
                );
            }
        }
        if dev.h_kmt_context.is_null() {
            if let Some(create_ctx_cb) = kt.pfnCreateContextCb {
                let mut ctx_cb: D3DDDICB_CREATECONTEXT = core::mem::zeroed();
                ctx_cb.NodeOrdinal = 0;
                ctx_cb.EngineAffinity = 1;
                let hr = create_ctx_cb(dev.h_rt_device, &mut ctx_cb);
                if hr == S_OK && !ctx_cb.hContext.is_null() {
                    dev.h_kmt_context = ctx_cb.hContext;
                }
            }
        }
    }

    let slot = (*args).hDrvDevice.pDrvPrivate as *mut *mut UmdDevice;
    *slot = Box::into_raw(dev);

    if !(*args).ppfnRetrieveSubObject.is_null() {
        *((*args).ppfnRetrieveSubObject as *mut PVOID) = umd_retrieve_sub_object as PVOID;
    }

    // Populate DXGI Base DDI function table matching the exact negotiated DDI interface version.
    if !(*args).DXGIBaseDDI.pDXGIDDIBaseFunctions.is_null() {
        let dxgi_ptr = (*args).DXGIBaseDDI.pDXGIDDIBaseFunctions;
        let dxgi = &mut *dxgi_ptr;
        dxgi.pfnPresent = Some(dxgi_present);
        dxgi.pfnGetGammaCaps = Some(dxgi_get_gamma_caps);
        dxgi.pfnSetDisplayMode = Some(dxgi_set_display_mode);
        dxgi.pfnSetResourcePriority = Some(dxgi_set_resource_priority);
        dxgi.pfnQueryResourceResidency = Some(dxgi_query_resource_residency);
        dxgi.pfnRotateResourceIdentities = Some(dxgi_rotate_resource_identities);
        dxgi.pfnBlt = Some(dxgi_blt);
        if iface >= D3D11_0_DDI_INTERFACE_VERSION {
            dxgi.pfnResolveSharedResource = Some(dxgi_resolve_shared_resource);
        }
        if iface >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
            let d14 = &mut *(dxgi_ptr as *mut DXGI1_4_DDI_BASE_FUNCTIONS);
            d14.base1_3.pfnBlt1 = Some(dxgi_blt1);
            d14.base1_3.pfnOfferResources = Some(dxgi_offer_resources);
            d14.base1_3.pfnReclaimResources = Some(dxgi_reclaim_resources);
            d14.base1_3.pfnGetMultiplaneOverlayCaps = Some(dxgi_get_multiplane_overlay_caps);
            d14.base1_3.pfnGetMultiplaneOverlayGroupCaps =
                Some(dxgi_get_multiplane_overlay_group_caps);
            d14.base1_3.pfnReserved1 = Some(dxgi_noop_ok);
            d14.base1_3.pfnPresentMultiplaneOverlay = Some(dxgi_present_multiplane_overlay);
            d14.base1_3.pfnReserved2 = Some(dxgi_noop_ok);
            d14.base1_3.pfnPresent1 = Some(dxgi_present1);
            d14.base1_3.pfnCheckPresentDurationSupport =
                Some(dxgi_check_present_duration_support);
            d14.pfnTrimResidencySet = Some(dxgi_trim_residency_set);
            d14.pfnCheckMultiplaneOverlayColorSpaceSupport =
                Some(dxgi_check_multiplane_overlay_color_space_support);
            d14.pfnPresentMultiplaneOverlay1 = Some(dxgi_present_multiplane_overlay1);
        } else if iface >= D3DWDDM1_3_DDI_INTERFACE_VERSION {
            let d13 = &mut *(dxgi_ptr as *mut DXGI1_3_DDI_BASE_FUNCTIONS);
            d13.pfnBlt1 = Some(dxgi_blt1);
            d13.pfnOfferResources = Some(dxgi_offer_resources);
            d13.pfnReclaimResources = Some(dxgi_reclaim_resources);
            d13.pfnGetMultiplaneOverlayCaps = Some(dxgi_get_multiplane_overlay_caps);
            d13.pfnGetMultiplaneOverlayGroupCaps = Some(dxgi_get_multiplane_overlay_group_caps);
            d13.pfnReserved1 = Some(dxgi_noop_ok);
            d13.pfnPresentMultiplaneOverlay = Some(dxgi_present_multiplane_overlay);
            d13.pfnReserved2 = Some(dxgi_noop_ok);
            d13.pfnPresent1 = Some(dxgi_present1);
            d13.pfnCheckPresentDurationSupport = Some(dxgi_check_present_duration_support);
        } else if iface >= D3D11_1_DDI_INTERFACE_VERSION {
            let d12 = &mut *(dxgi_ptr as *mut DXGI1_2_DDI_BASE_FUNCTIONS);
            d12.pfnBlt1 = Some(dxgi_blt1);
            d12.pfnOfferResources = Some(dxgi_offer_resources);
            d12.pfnReclaimResources = Some(dxgi_reclaim_resources);
            d12.pfnGetMultiplaneOverlayCaps = Some(dxgi_get_multiplane_overlay_caps);
            d12.pfnGetMultiplaneOverlayFilterRange = Some(dxgi_noop_ok);
            d12.pfnCheckMultiplaneOverlaySupport = Some(dxgi_check_multiplane_overlay_support);
            d12.pfnPresentMultiplaneOverlay = Some(dxgi_present_multiplane_overlay);
        }
    }

    // Determine exact caller DeviceFuncs table size so we never overflow smaller caller buffers.
    let table_bytes = if iface >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
        if build >= 9 || (*args).Version == 0 {
            size_of::<D3DWDDM2_0DDI_DEVICEFUNCS>()
        } else {
            size_of::<D3DWDDM2_0DDI_DEVICEFUNCS>() - size_of::<PVOID>()
        }
    } else if iface >= D3DWDDM1_3_DDI_INTERFACE_VERSION {
        size_of::<D3DWDDM1_3DDI_DEVICEFUNCS>()
    } else if iface >= D3D11_1_DDI_INTERFACE_VERSION {
        size_of::<D3D11_1DDI_DEVICEFUNCS>()
    } else {
        size_of::<D3D11DDI_DEVICEFUNCS>()
    };

    let f = &mut *(*args).p11DeviceFuncs;
    // Populate every slot with a zero-returning safe default first so CFG / d3d11.dll never
    // dereferences NULL or receives uninitialized RAX from a void stub.
    let slots = core::slice::from_raw_parts_mut(
        (f as *mut D3D11DDI_DEVICEFUNCS) as *mut PVOID,
        table_bytes / size_of::<PVOID>(),
    );
    for s in slots.iter_mut() {
        *s = umd_noop_zero as PVOID;
    }

    // High-frequency slots
    f.pfnDefaultConstantBufferUpdateSubresourceUP = umd_resource_update_subresource_up as PVOID;
    f.pfnVsSetConstantBuffers = umd_vs_set_constant_buffers as PVOID;
    f.pfnPsSetShaderResources = umd_ps_set_shader_resources as PVOID;
    f.pfnPsSetShader = Some(umd_ps_set_shader);
    f.pfnPsSetSamplers = umd_ps_set_samplers as PVOID;
    f.pfnVsSetShader = Some(umd_vs_set_shader);
    f.pfnDrawIndexed = Some(umd_draw_indexed);
    f.pfnDraw = Some(umd_draw);
    f.pfnDynamicIABufferMapNoOverwrite = umd_resource_map as PVOID;
    f.pfnDynamicIABufferUnmap = umd_resource_unmap as PVOID;
    f.pfnDynamicConstantBufferMapDiscard = umd_resource_map as PVOID;
    f.pfnDynamicIABufferMapDiscard = umd_resource_map as PVOID;
    f.pfnDynamicConstantBufferUnmap = umd_resource_unmap as PVOID;
    f.pfnPsSetConstantBuffers = umd_ps_set_constant_buffers as PVOID;
    f.pfnIaSetInputLayout = Some(umd_ia_set_input_layout);
    f.pfnIaSetVertexBuffers = Some(umd_ia_set_vertex_buffers);
    f.pfnIaSetIndexBuffer = Some(umd_ia_set_index_buffer);

    // Middle-frequency slots
    f.pfnDrawIndexedInstanced = Some(umd_draw_indexed_instanced);
    f.pfnDrawInstanced = Some(umd_draw_instanced);
    f.pfnDynamicResourceMapDiscard = umd_resource_map as PVOID;
    f.pfnDynamicResourceUnmap = umd_resource_unmap as PVOID;
    f.pfnGsSetConstantBuffers = umd_gs_set_constant_buffers as PVOID;
    f.pfnGsSetShader = umd_gs_set_shader as PVOID;
    f.pfnIaSetTopology = Some(umd_ia_set_topology);
    f.pfnStagingResourceMap = umd_resource_map as PVOID;
    f.pfnStagingResourceUnmap = umd_resource_unmap as PVOID;
    f.pfnVsSetShaderResources = umd_vs_set_shader_resources as PVOID;
    f.pfnVsSetSamplers = umd_vs_set_samplers as PVOID;
    f.pfnGsSetShaderResources = umd_gs_set_shader_resources as PVOID;
    f.pfnGsSetSamplers = umd_gs_set_samplers as PVOID;
    f.pfnSetRenderTargets = umd_set_render_targets as PVOID;
    f.pfnSetBlendState = Some(umd_set_blend_state);
    f.pfnSetDepthStencilState = Some(umd_set_depth_stencil_state);
    f.pfnSetRasterizerState = Some(umd_set_rasterizer_state);
    f.pfnResourceCopyRegion = umd_resource_copy_region as PVOID;
    f.pfnResourceUpdateSubresourceUP = umd_resource_update_subresource_up as PVOID;
    f.pfnSetViewports = Some(umd_set_viewports);
    f.pfnSetScissorRects = Some(umd_set_scissor_rects);
    f.pfnQueryEnd = umd_query_end as PVOID;
    f.pfnQueryBegin = umd_query_begin as PVOID;
    f.pfnClearRenderTargetView = Some(umd_clear_rtv);
    f.pfnClearDepthStencilView = Some(umd_clear_dsv);
    f.pfnQueryGetData = umd_query_get_data as PVOID;
    f.pfnFlush = Some(umd_flush);
    f.pfnGenMips = umd_gen_mips as PVOID;
    f.pfnResourceCopy = umd_resource_copy as PVOID;
    f.pfnResourceResolveSubresource = umd_resource_resolve_subresource as PVOID;

    // Infrequent resource / view / state / shader management
    f.pfnResourceMap = umd_resource_map as PVOID;
    f.pfnResourceUnmap = umd_resource_unmap as PVOID;
    f.pfnResourceIsStagingBusy = umd_resource_is_staging_busy as PVOID;
    f.pfnCalcPrivateResourceSize = umd_calc_private_resource_size as PVOID;
    f.pfnCalcPrivateOpenedResourceSize = umd_calc_private_resource_size as PVOID;
    f.pfnCreateResource = umd_create_resource as PVOID;
    f.pfnOpenResource = umd_open_resource as PVOID;
    f.pfnDestroyResource = umd_destroy_resource as PVOID;
    f.pfnCalcPrivateShaderResourceViewSize = umd_calc_handle_size as PVOID;
    f.pfnCreateShaderResourceView = umd_create_shader_resource_view as PVOID;
    f.pfnDestroyShaderResourceView = umd_destroy_shader_resource_view as PVOID;
    f.pfnCalcPrivateRenderTargetViewSize = umd_calc_handle_size as PVOID;
    f.pfnCreateRenderTargetView = umd_create_render_target_view as PVOID;
    f.pfnDestroyRenderTargetView = umd_destroy_render_target_view as PVOID;
    f.pfnCalcPrivateDepthStencilViewSize = umd_calc_handle_size as PVOID;
    f.pfnCreateDepthStencilView = umd_create_depth_stencil_view as PVOID;
    f.pfnDestroyDepthStencilView = umd_destroy_depth_stencil_view as PVOID;
    f.pfnCalcPrivateElementLayoutSize = umd_calc_handle_size as PVOID;
    f.pfnCreateElementLayout = umd_create_element_layout as PVOID;
    f.pfnDestroyElementLayout = umd_destroy_element_layout as PVOID;
    f.pfnCalcPrivateBlendStateSize = umd_calc_handle_size as PVOID;
    f.pfnCreateBlendState = umd_create_blend_state as PVOID;
    f.pfnDestroyBlendState = umd_destroy_blend_state as PVOID;
    f.pfnCalcPrivateDepthStencilStateSize = umd_calc_handle_size as PVOID;
    f.pfnCreateDepthStencilState = umd_create_depth_stencil_state as PVOID;
    f.pfnDestroyDepthStencilState = umd_destroy_depth_stencil_state as PVOID;
    f.pfnCalcPrivateRasterizerStateSize = umd_calc_handle_size as PVOID;
    f.pfnCreateRasterizerState = umd_create_rasterizer_state as PVOID;
    f.pfnDestroyRasterizerState = umd_destroy_rasterizer_state as PVOID;
    f.pfnCalcPrivateShaderSize = umd_calc_handle_size as PVOID;
    f.pfnCreateVertexShader = umd_create_vertex_shader as PVOID;
    f.pfnCreateGeometryShader = umd_create_geometry_shader as PVOID;
    f.pfnCreatePixelShader = umd_create_pixel_shader as PVOID;
    f.pfnCalcPrivateGeometryShaderWithStreamOutput = umd_calc_handle_size as PVOID;
    f.pfnCreateGeometryShaderWithStreamOutput = umd_create_gs_with_so as PVOID;
    f.pfnDestroyShader = umd_destroy_shader as PVOID;
    f.pfnCalcPrivateSamplerSize = umd_calc_handle_size as PVOID;
    f.pfnCreateSampler = umd_create_sampler as PVOID;
    f.pfnDestroySampler = umd_destroy_sampler as PVOID;
    f.pfnCalcPrivateQuerySize = umd_calc_handle_size as PVOID;
    f.pfnCreateQuery = umd_create_query as PVOID;
    f.pfnDestroyQuery = umd_destroy_query as PVOID;
    f.pfnCheckFormatSupport = umd_check_format_support as PVOID;
    f.pfnCheckMultisampleQualityLevels = umd_check_msaa_levels as PVOID;
    f.pfnCheckCounterInfo = umd_check_counter_info as PVOID;
    f.pfnDestroyDevice = Some(umd_destroy_device);

    // D3D10.1 & D3D11.0 tessellation, shader-with-ifaces, compute & UAV entries
    f.pfnResourceConvert = umd_resource_copy as PVOID;
    f.pfnResourceConvertRegion = umd_resource_copy_region as PVOID;
    f.pfnHsSetShaderResources = umd_hs_set_shader_resources as PVOID;
    f.pfnHsSetShader = umd_hs_set_shader as PVOID;
    f.pfnHsSetSamplers = umd_hs_set_samplers as PVOID;
    f.pfnHsSetConstantBuffers = umd_hs_set_constant_buffers as PVOID;
    f.pfnDsSetShaderResources = umd_ds_set_shader_resources as PVOID;
    f.pfnDsSetShader = umd_ds_set_shader as PVOID;
    f.pfnDsSetSamplers = umd_ds_set_samplers as PVOID;
    f.pfnDsSetConstantBuffers = umd_ds_set_constant_buffers as PVOID;
    f.pfnCreateHullShader = umd_create_hull_shader as PVOID;
    f.pfnCreateDomainShader = umd_create_domain_shader as PVOID;
    f.pfnCalcPrivateTessellationShaderSize = umd_calc_handle_size as PVOID;
    f.pfnPsSetShaderWithIfaces = umd_ps_set_shader_with_ifaces as PVOID;
    f.pfnVsSetShaderWithIfaces = umd_vs_set_shader_with_ifaces as PVOID;
    f.pfnGsSetShaderWithIfaces = umd_gs_set_shader_with_ifaces as PVOID;
    f.pfnHsSetShaderWithIfaces = umd_hs_set_shader_with_ifaces as PVOID;
    f.pfnDsSetShaderWithIfaces = umd_ds_set_shader_with_ifaces as PVOID;
    f.pfnCsSetShaderWithIfaces = umd_cs_set_shader_with_ifaces as PVOID;
    f.pfnCreateComputeShader = umd_create_compute_shader as PVOID;
    f.pfnCsSetShader = Some(umd_cs_set_shader);
    f.pfnCsSetShaderResources = umd_cs_set_shader_resources as PVOID;
    f.pfnCsSetSamplers = umd_cs_set_samplers as PVOID;
    f.pfnCsSetConstantBuffers = umd_cs_set_constant_buffers as PVOID;
    f.pfnCalcPrivateUnorderedAccessViewSize = umd_calc_handle_size as PVOID;
    f.pfnCreateUnorderedAccessView = umd_create_uav as PVOID;
    f.pfnDestroyUnorderedAccessView = umd_destroy_uav as PVOID;
    f.pfnClearUnorderedAccessViewUint = umd_clear_uav_uint as PVOID;
    f.pfnClearUnorderedAccessViewFloat = umd_clear_uav_float as PVOID;
    f.pfnCsSetUnorderedAccessViews = umd_cs_set_uavs as PVOID;
    f.pfnDispatch = Some(umd_dispatch);

    // D3D11.1+ signature overrides & appended entries (offsets 1200..1240)
    if iface >= D3D11_1_DDI_INTERFACE_VERSION {
        f.pfnDefaultConstantBufferUpdateSubresourceUP =
            umd_resource_update_subresource_up_11_1 as PVOID;
        f.pfnResourceUpdateSubresourceUP = umd_resource_update_subresource_up_11_1 as PVOID;
        f.pfnResourceCopyRegion = umd_resource_copy_region_11_1 as PVOID;
        f.pfnResourceConvertRegion = umd_resource_copy_region_11_1 as PVOID;
        f.pfnVsSetConstantBuffers = umd_vs_set_constant_buffers_11_1 as PVOID;
        f.pfnPsSetConstantBuffers = umd_ps_set_constant_buffers_11_1 as PVOID;
        f.pfnGsSetConstantBuffers = umd_gs_set_constant_buffers_11_1 as PVOID;
        f.pfnHsSetConstantBuffers = umd_hs_set_constant_buffers_11_1 as PVOID;
        f.pfnDsSetConstantBuffers = umd_ds_set_constant_buffers_11_1 as PVOID;
        f.pfnCsSetConstantBuffers = umd_cs_set_constant_buffers_11_1 as PVOID;
        f.pfnCreateBlendState = umd_create_blend_state_11_1 as PVOID;
        f.pfnCreateRasterizerState = umd_create_rasterizer_state_11_1 as PVOID;
        f.pfnFlush = Some(core::mem::transmute::<
            unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT) -> BOOL,
            unsafe extern "system" fn(D3D10DDI_HDEVICE),
        >(umd_flush_11_1));

        let f11_1 = &mut *((f as *mut D3D11DDI_DEVICEFUNCS) as *mut D3D11_1DDI_DEVICEFUNCS);
        f11_1.pfnDiscard = umd_discard as PVOID;
        f11_1.pfnAssignDebugBinary = umd_assign_debug_binary as PVOID;
        f11_1.pfnDynamicConstantBufferMapNoOverwrite = umd_resource_map as PVOID;
        f11_1.pfnCheckDirectFlipSupport = umd_check_direct_flip_support as PVOID;
        f11_1.pfnClearView = umd_clear_view as PVOID;
    }

    // WDDM 1.3+ overrides & appended entries (offsets 1240..1312)
    if iface >= D3DWDDM1_3_DDI_INTERFACE_VERSION {
        f.pfnCheckMultisampleQualityLevels = umd_check_msaa_levels_wddm1_3 as PVOID;
        let f1_3 = &mut *((f as *mut D3D11DDI_DEVICEFUNCS) as *mut D3DWDDM1_3DDI_DEVICEFUNCS);
        f1_3.pfnSetMarker = umd_set_marker as PVOID;
        f1_3.pfnSetMarkerMode = umd_set_marker_mode as PVOID;
    }

    // WDDM 2.0+ overrides & appended entries (offsets 1312..1344)
    if iface >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
        f.pfnFlush = Some(core::mem::transmute::<
            unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT) -> BOOL,
            unsafe extern "system" fn(D3D10DDI_HDEVICE),
        >(umd_flush_wddm2_0));
        f.pfnCreateRasterizerState = umd_create_rasterizer_state_wddm2_0 as PVOID;
        f.pfnCreateRenderTargetView = umd_create_render_target_view_wddm2_0 as PVOID;
        f.pfnCreateShaderResourceView = umd_create_shader_resource_view_wddm2_0 as PVOID;
        f.pfnCreateUnorderedAccessView = umd_create_uav_wddm2_0 as PVOID;
        f.pfnCreateQuery = umd_create_query_wddm2_0 as PVOID;

        let base_ptr = (f as *mut D3D11DDI_DEVICEFUNCS) as *mut PVOID;
        *base_ptr.add(164) = umd_set_hardware_protection as PVOID;
        *base_ptr.add(165) = umd_get_resource_layout as PVOID;
        *base_ptr.add(166) = umd_retrieve_shader_comment as PVOID;
        if table_bytes >= size_of::<D3DWDDM2_0DDI_DEVICEFUNCS>() {
            *base_ptr.add(167) = umd_set_hardware_protection_state as PVOID;
        }
    }

    S_OK
}

// ---------------------------------------------------------------------------
// DXGI Base DDI Implementations
// ---------------------------------------------------------------------------

unsafe extern "system" fn dxgi_present(args: *mut DXGI_DDI_ARG_PRESENT) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let p = &*args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: p.hDevice as PVOID,
    };
    if let Some(dev) = get_dev(h_dev) {
        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CALLED, 0, 4);
        let h_src = D3D10DDI_HRESOURCE {
            pDrvPrivate: p.hSurfaceToPresent as PVOID,
        };
        let h_dst = D3D10DDI_HRESOURCE {
            pDrvPrivate: p.hDstResource as PVOID,
        };

        // Snapshot destination metadata first so we never hold two `&mut UmdResource` aliases.
        let dst_info = if p.hDstResource != 0 {
            get_res(h_dst).map(|d| {
                (
                    d.km_alloc_handle,
                    d.host_res_id,
                    d.width,
                    d.height,
                    d.is_scanout_primary,
                    d.mip_levels.max(1),
                )
            })
        } else {
            None
        };
        let dst_km_alloc = dst_info.map_or(0, |d| d.0);

        // Blt Present: when DXGI specifies a distinct `hDstResource` (DWM redirection surface,
        // windowed swapchain, or RDP indirect capture surface), copy `src -> dst` in VirGL
        // BEFORE flushing and calling `pfnPresentCb` so the destination never stays solid black.
        let mut copied_to_dst = false;
        if p.hSurfaceToPresent != 0 && p.hDstResource != 0 && p.hSurfaceToPresent != p.hDstResource {
            if let (Some(src), Some((_, dst_host_id, dst_w, dst_h, _, dst_mips))) =
                (get_res(h_src), dst_info)
            {
                if src.host_res_id != 0 && dst_host_id != 0 {
                    let src_mips = src.mip_levels.max(1);
                    let src_level = p.SrcSubResourceIndex % src_mips;
                    let src_layer = p.SrcSubResourceIndex / src_mips;
                    let dst_level = p.DstSubResourceIndex % dst_mips;
                    let dst_layer = p.DstSubResourceIndex / dst_mips;
                    let w = ((src.width >> src_level).max(1))
                        .min((dst_w >> dst_level).max(1));
                    let h = ((src.height >> src_level).max(1))
                        .min((dst_h >> dst_level).max(1));
                    dev.encoder.resource_copy_region(
                        dst_host_id,
                        dst_level,
                        0,
                        0,
                        dst_layer,
                        src.host_res_id,
                        src_level,
                        0,
                        0,
                        src_layer,
                        w,
                        h,
                        1,
                    );
                    copied_to_dst = true;
                }
            }
        }
        if copied_to_dst {
            if let Some(dst) = get_res(h_dst) {
                dst.mark_dirty_read_full();
                dst.mark_dirty_aperture_full();
            }
        }

        let _ = dev.flush();

        // Sync rendered VirGL pixels into Aperture ONLY for GDI / cross-adapter surfaces.
        if p.hDstResource != 0 && p.hDstResource != p.hSurfaceToPresent {
            if let Some(dst) = get_res(h_dst) {
                sync_virgl_to_aperture_via_lock2(dev, dst, None);
            }
        } else if let Some(src) = get_res(h_src) {
            sync_virgl_to_aperture_via_lock2(dev, src, None);
        }

        if let Some(src) = get_res(h_src) {
            if !dev.dxgi_callbacks.is_null()
                && !dev.h_rt_device.is_null()
                && !p.pDXGIContext.is_null()
                && src.km_alloc_handle != 0
            {
                if let Some(present_cb_fn) = (*dev.dxgi_callbacks).pfnPresentCb {
                    let mut present_cb: DXGIDDICB_PRESENT = core::mem::zeroed();
                    present_cb.hSrcAllocation = src.km_alloc_handle;
                    present_cb.hDstAllocation = dst_km_alloc;
                    present_cb.pDXGIContext = p.pDXGIContext;
                    present_cb.hContext = dev.h_kmt_context;
                    let hr = present_cb_fn(dev.h_rt_device, &mut present_cb);
                    if hr == S_OK {
                        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CB_OK, 0, 0);
                    } else {
                        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CB_FAIL, hr as u32, 0);
                        if umd_trace_enabled() {
                            eprintln!(
                                "[viogpu3d_umd] pfnPresentCb returned 0x{:08X} (src_km={} dst_km={} hCtx={:p})",
                                hr as u32, src.km_alloc_handle, dst_km_alloc, dev.h_kmt_context
                            );
                        }
                        if hr == D3DDDIERR_DEVICEREMOVED
                            || hr == DXGI_ERROR_DEVICE_REMOVED
                            || hr == DXGI_ERROR_DEVICE_RESET
                            || hr == DXGI_DDI_ERR_WASSTILLDRAWING
                        {
                            return hr;
                        }
                    }
                }
            }
            let (flush_id, flush_w, flush_h, should_flush) = match dst_info {
                Some((_, dst_host_id, dst_w, dst_h, true, _)) if dst_host_id != 0 => {
                    (dst_host_id, dst_w.max(1), dst_h.max(1), true)
                }
                _ => (
                    src.host_res_id,
                    src.width.max(1),
                    src.height.max(1),
                    src.is_scanout_primary,
                ),
            };
            if should_flush && flush_id != 0 {
                let rect = VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: flush_w,
                    height: flush_h,
                };
                let _ = escape_flush_scanout(dev.transport.as_mut(), 0, flush_id, rect);
            }
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_blt(args: *mut DXGI_DDI_ARG_BLT) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let b = &*args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: b.hDevice as PVOID,
    };
    let h_dst = D3D10DDI_HRESOURCE {
        pDrvPrivate: b.hDstResource as PVOID,
    };
    let h_src = D3D10DDI_HRESOURCE {
        pDrvPrivate: b.hSrcResource as PVOID,
    };
    if b.DstRight > b.DstLeft && b.DstBottom > b.DstTop {
        let req_w = b.DstRight - b.DstLeft;
        let req_h = b.DstBottom - b.DstTop;
        if let (Some(dev), Some(dst), Some(src)) = (get_dev(h_dev), get_res(h_dst), get_res(h_src))
        {
            let w = req_w
                .min(src.width)
                .min(dst.width.saturating_sub(b.DstLeft))
                .max(1);
            let h = req_h
                .min(src.height)
                .min(dst.height.saturating_sub(b.DstTop))
                .max(1);
            if dst.host_res_id != 0 && src.host_res_id != 0 {
                let dst_mips = dst.mip_levels.max(1);
                let src_mips = src.mip_levels.max(1);
                let dst_level = b.DstSubresource % dst_mips;
                let dst_layer = b.DstSubresource / dst_mips;
                let src_level = b.SrcSubresource % src_mips;
                let src_layer = b.SrcSubresource / src_mips;
                dev.encoder.resource_copy_region(
                    dst.host_res_id,
                    dst_level,
                    b.DstLeft,
                    b.DstTop,
                    dst_layer,
                    src.host_res_id,
                    src_level,
                    0,
                    0,
                    src_layer,
                    w,
                    h,
                    1,
                );
                dst.mark_dirty_read_rect(b.DstLeft, b.DstTop, w, h);
                dst.mark_dirty_aperture_rect(b.DstLeft, b.DstTop, w, h);
            }
        }
    } else {
        umd_resource_copy(h_dev, h_dst, h_src);
    }
    if let Some(dev) = get_dev(h_dev) {
        let _ = dev.flush();
        if let Some(dst) = get_res(h_dst) {
            let dirty_y = if b.DstBottom > b.DstTop {
                Some((b.DstTop, b.DstBottom))
            } else {
                None
            };
            sync_virgl_to_aperture_via_lock2(dev, dst, dirty_y);
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_get_gamma_caps(_args: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dxgi_set_display_mode(_args: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dxgi_set_resource_priority(_args: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dxgi_query_resource_residency(
    args: *mut DXGI_DDI_ARG_QUERYRESOURCERESIDENCY,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let q = &*args;
    if !q.pStatus.is_null() {
        for i in 0..q.Resources {
            *q.pStatus.add(i) = DXGI_DDI_RESIDENCY_FULLY_RESIDENT;
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_rotate_resource_identities(
    args: *mut DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let rot = &*args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: rot.hDevice as PVOID,
    };
    let Some(dev) = get_dev(h_dev) else {
        return S_OK;
    };
    dev.report_diag(viogpu_abi::umd_diag_flags::ROTATE_CALLED, 0, 0);

    let count = rot.Resources as usize;
    if rot.pResources.is_null() || count < 2 {
        return S_OK;
    }

    // Flush any queued VirGL commands referencing the pre-rotation resource identities first.
    let _ = dev.flush();

    let mut ptrs: Vec<*mut UmdResource> = Vec::with_capacity(count);
    for i in 0..count {
        let h_res = D3D10DDI_HRESOURCE {
            pDrvPrivate: *rot.pResources.add(i) as PVOID,
        };
        if let Some(r) = get_res(h_res) {
            ptrs.push(r as *mut UmdResource);
        } else {
            return S_OK;
        }
    }

    // Rotate identities left by 1 (`0 <= 1, 1 <= 2, ..., N-1 <= 0`) per WDK `dxgiddi.h`.
    let first = &mut *ptrs[0];
    let saved_host_res_id = first.host_res_id;
    let saved_km_alloc = first.km_alloc_handle;
    let saved_km_res = first.km_resource_handle;
    let saved_kmd_owns = first.kmd_owns_host_res;
    let saved_gpu_va = first.gpu_va;
    let saved_gpu_va_size = first.gpu_va_size;
    let saved_is_resident = first.is_resident;
    let saved_synced_once = first.aperture_synced_once;
    let saved_ap_dirty_full = first.dirty_aperture_full;
    let saved_ap_dirty_box = first.dirty_aperture_box;
    let saved_downloaded_once = first.has_downloaded_once;
    let saved_dirty_full = first.dirty_read_full;
    let saved_dirty_box = first.dirty_read_box;
    let saved_shadow = core::mem::take(&mut first.shadow);

    for i in 0..(count - 1) {
        let dst = &mut *ptrs[i];
        let src = &mut *ptrs[i + 1];
        dst.host_res_id = src.host_res_id;
        dst.km_alloc_handle = src.km_alloc_handle;
        dst.km_resource_handle = src.km_resource_handle;
        dst.kmd_owns_host_res = src.kmd_owns_host_res;
        dst.gpu_va = src.gpu_va;
        dst.gpu_va_size = src.gpu_va_size;
        dst.is_resident = src.is_resident;
        dst.aperture_synced_once = src.aperture_synced_once;
        dst.dirty_aperture_full = src.dirty_aperture_full;
        dst.dirty_aperture_box = src.dirty_aperture_box;
        dst.has_downloaded_once = src.has_downloaded_once;
        dst.dirty_read_full = src.dirty_read_full;
        dst.dirty_read_box = src.dirty_read_box;
        dst.shadow = core::mem::take(&mut src.shadow);
    }

    let last = &mut *ptrs[count - 1];
    last.host_res_id = saved_host_res_id;
    last.km_alloc_handle = saved_km_alloc;
    last.km_resource_handle = saved_km_res;
    last.kmd_owns_host_res = saved_kmd_owns;
    last.gpu_va = saved_gpu_va;
    last.gpu_va_size = saved_gpu_va_size;
    last.is_resident = saved_is_resident;
    last.aperture_synced_once = saved_synced_once;
    last.dirty_aperture_full = saved_ap_dirty_full;
    last.dirty_aperture_box = saved_ap_dirty_box;
    last.has_downloaded_once = saved_downloaded_once;
    last.dirty_read_full = saved_dirty_full;
    last.dirty_read_box = saved_dirty_box;
    last.shadow = saved_shadow;

    // Rebind any existing VirGL RTV Surfaces pointing to rotated resources so subsequent
    // clears/draws target the resource's new `host_res_id`.
    let rtv_updates: Vec<(u32, RtvMeta, u32)> = dev
        .rtv_metas
        .iter()
        .filter_map(|(&h, &meta)| {
            if ptrs.contains(&meta.res_ptr) {
                let new_id = (*meta.res_ptr).host_res_id;
                Some((h, meta, new_id))
            } else {
                None
            }
        })
        .collect();

    let mut need_rebind_fb = false;
    for (handle, meta, new_id) in rtv_updates {
        if new_id != 0 {
            dev.encoder.destroy_object(VirglObjectType::Surface, handle);
            dev.encoder.create_surface(
                handle,
                new_id,
                meta.pipe_format,
                meta.level,
                meta.first_layer,
                meta.last_layer,
            );
            dev.surfaces.insert(handle, new_id);
            if dev.active_rtv_handles.contains(&handle) {
                need_rebind_fb = true;
            }
        }
    }
    let dsv_updates: Vec<(u32, DsvMeta, u32)> = dev
        .dsv_metas
        .iter()
        .filter_map(|(&h, &meta)| {
            if ptrs.contains(&meta.res_ptr) {
                let new_id = (*meta.res_ptr).host_res_id;
                Some((h, meta, new_id))
            } else {
                None
            }
        })
        .collect();
    for (handle, meta, new_id) in dsv_updates {
        if new_id != 0 {
            dev.encoder.destroy_object(VirglObjectType::Surface, handle);
            dev.encoder.create_surface(
                handle,
                new_id,
                meta.pipe_format,
                meta.level,
                meta.first_layer,
                meta.last_layer,
            );
            if dev.active_dsv_handle == handle {
                need_rebind_fb = true;
            }
        }
    }
    for meta in dev.uav_metas.values_mut() {
        if ptrs.contains(&meta.res_ptr) {
            meta.host_res_id = (*meta.res_ptr).host_res_id;
        }
    }
    if need_rebind_fb {
        let active_rtvs = dev.active_rtv_handles.clone();
        let active_dsv = dev.active_dsv_handle;
        dev.encoder.set_framebuffer_state(active_dsv, &active_rtvs);
    }
    dev.active_rtvs_dirty_marked = false;

    // Rebind any existing VirGL SamplerViews pointing to rotated resources.
    // Destroying a `SamplerView` handle in `virglrenderer` unbinds it on the host, so we must
    // invalidate `emitted_srvs` for any stage referencing rotated views and re-emit them immediately.
    let srv_updates: Vec<(u32, SrvMeta, u32)> = dev
        .srv_metas
        .iter()
        .filter_map(|(&h, &meta)| {
            if ptrs.contains(&meta.res_ptr) {
                let new_id = (*meta.res_ptr).host_res_id;
                Some((h, meta, new_id))
            } else {
                None
            }
        })
        .collect();
    let mut rotated_srv_stages = [false; 6];
    for (handle, mut meta, new_id) in srv_updates {
        if new_id != 0 {
            dev.encoder
                .destroy_object(VirglObjectType::SamplerView, handle);
            dev.encoder.create_sampler_view_with_target(
                handle,
                new_id,
                meta.target,
                meta.pipe_format,
                meta.first_layer as u16,
                meta.last_layer as u16,
                meta.first_level,
                meta.last_level,
                meta.swizzle,
            );
            meta.host_res_id = new_id;
            dev.srv_metas.insert(handle, meta);
            for stage_idx in 0..6 {
                if dev.bound_srvs[stage_idx].contains(&handle)
                    || dev.emitted_srvs[stage_idx].contains(&handle)
                {
                    rotated_srv_stages[stage_idx] = true;
                }
            }
        }
    }
    const SRV_STAGES: [PipeShaderType; 6] = [
        PipeShaderType::Vertex,
        PipeShaderType::Fragment,
        PipeShaderType::Geometry,
        PipeShaderType::TessCtrl,
        PipeShaderType::TessEval,
        PipeShaderType::Compute,
    ];
    for (stage_idx, &stage) in SRV_STAGES.iter().enumerate() {
        if rotated_srv_stages[stage_idx] {
            dev.emitted_srvs[stage_idx].fill(0);
            dev.emitted_srv_counts[stage_idx] = 0;
            dev.emit_sampler_views_if_changed(stage_idx, stage);
        }
    }

    S_OK
}

unsafe extern "system" fn dxgi_resolve_shared_resource(
    args: *mut DXGI_DDI_ARG_RESOLVESHAREDRESOURCE,
) -> HRESULT {
    if !args.is_null() {
        let r = &*args;
        let h_dev = D3D10DDI_HDEVICE {
            pDrvPrivate: r.hDevice as PVOID,
        };
        let h_res = D3D10DDI_HRESOURCE {
            pDrvPrivate: r.hResource as PVOID,
        };
        if let Some(dev) = get_dev(h_dev) {
            let _ = dev.flush();
            if let Some(res) = get_res(h_res) {
                if res.aperture_synced_once
                    && !res.dirty_aperture_full
                    && res.dirty_aperture_box.is_none()
                {
                    return S_OK;
                }
                let dirty_box = if !res.dirty_aperture_full {
                    res.dirty_aperture_box
                } else {
                    None
                };
                sync_virgl_to_aperture_with_box(dev, res, dirty_box, None);
            }
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_noop_ok(_args: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dxgi_present1(args: *mut DXGI_DDI_ARG_PRESENT1) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let p = &mut *args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: p.hDevice as PVOID,
    };
    if let Some(dev) = get_dev(h_dev) {
        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CALLED, 0, 4);
        if dev.interface_version >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
            p.BackBufferMultiplicity = 1;
        }

        // Per WDK `DXGI_DDI_ARG_PRESENT1`: when `SurfacesToPresent > 1`, `hDstResource` is NULL
        // and the driver must translate the LAST source surface (`phSurfacesToPresent[n - 1]`)
        // for `pfnPresentCb` (earlier entries are released flip surfaces).
        let (src_h, src_subres) = if !p.phSurfacesToPresent.is_null() && p.SurfacesToPresent > 0 {
            let last_idx = (p.SurfacesToPresent as usize) - 1;
            let s_last = &*p.phSurfacesToPresent.add(last_idx);
            (s_last.hSurface, s_last.SubResourceIndex)
        } else {
            (0, 0)
        };
        let h_src = D3D10DDI_HRESOURCE {
            pDrvPrivate: src_h as PVOID,
        };
        let h_dst = D3D10DDI_HRESOURCE {
            pDrvPrivate: p.hDstResource as PVOID,
        };
        let dst_info = if p.hDstResource != 0 {
            get_res(h_dst).map(|d| {
                (
                    d.km_alloc_handle,
                    d.host_res_id,
                    d.width,
                    d.height,
                    d.is_scanout_primary,
                    d.mip_levels.max(1),
                )
            })
        } else {
            None
        };
        let dst_km_alloc = dst_info.map_or(0, |d| d.0);

        // Blt Present1: copy `src -> dst` in VirGL (honoring `pDirtyRects` if supplied) before
        // flushing and calling `pfnPresentCb` so windowed / DWM / RDP surfaces receive rendered pixels.
        let mut copied_to_dst = false;
        if src_h != 0 && p.hDstResource != 0 && src_h != p.hDstResource {
            if let (Some(src), Some((_, dst_host_id, dst_w, dst_h, _, dst_mips))) =
                (get_res(h_src), dst_info)
            {
                if src.host_res_id != 0 && dst_host_id != 0 {
                    let src_mips = src.mip_levels.max(1);
                    let src_level = src_subres % src_mips;
                    let src_layer = src_subres / src_mips;
                    let dst_level = p.DstSubResourceIndex % dst_mips;
                    let dst_layer = p.DstSubResourceIndex / dst_mips;
                    let max_w = ((src.width >> src_level).max(1))
                        .min((dst_w >> dst_level).max(1));
                    let max_h = ((src.height >> src_level).max(1))
                        .min((dst_h >> dst_level).max(1));
                    if !p.pDirtyRects.is_null() && p.DirtyRects > 0 {
                        let rect_count = (p.DirtyRects as usize).min(256);
                        for i in 0..rect_count {
                            let r = *p.pDirtyRects.add(i);
                            if r.right <= r.left || r.bottom <= r.top || r.right <= 0 || r.bottom <= 0 {
                                continue;
                            }
                            let x0 = (r.left.max(0) as u32).min(max_w);
                            let y0 = (r.top.max(0) as u32).min(max_h);
                            let x1 = (r.right.max(0) as u32).min(max_w);
                            let y1 = (r.bottom.max(0) as u32).min(max_h);
                            if x1 > x0 && y1 > y0 {
                                dev.encoder.resource_copy_region(
                                    dst_host_id,
                                    dst_level,
                                    x0,
                                    y0,
                                    dst_layer,
                                    src.host_res_id,
                                    src_level,
                                    x0,
                                    y0,
                                    src_layer,
                                    x1 - x0,
                                    y1 - y0,
                                    1,
                                );
                                copied_to_dst = true;
                            }
                        }
                    } else {
                        dev.encoder.resource_copy_region(
                            dst_host_id,
                            dst_level,
                            0,
                            0,
                            dst_layer,
                            src.host_res_id,
                            src_level,
                            0,
                            0,
                            src_layer,
                            max_w,
                            max_h,
                            1,
                        );
                        copied_to_dst = true;
                    }
                }
            }
        }
        if copied_to_dst {
            if let Some(dst) = get_res(h_dst) {
                dst.mark_dirty_read_full();
                dst.mark_dirty_aperture_full();
            }
        }

        let _ = dev.flush();

        let dirty_y_range = if !p.pDirtyRects.is_null() && p.DirtyRects > 0 {
            let rect_count = (p.DirtyRects as usize).min(256);
            let mut min_y = u32::MAX;
            let mut max_y = 0u32;
            for i in 0..rect_count {
                let r = *p.pDirtyRects.add(i);
                if r.bottom > r.top {
                    min_y = min_y.min(r.top.max(0) as u32);
                    max_y = max_y.max(r.bottom.max(0) as u32);
                }
            }
            if max_y > min_y {
                Some((min_y, max_y))
            } else {
                None
            }
        } else {
            None
        };

        if p.hDstResource != 0 && p.hDstResource != src_h {
            if let Some(dst) = get_res(h_dst) {
                let effective_y = if dst.dirty_aperture_full {
                    None
                } else {
                    dirty_y_range
                };
                sync_virgl_to_aperture_via_lock2(dev, dst, effective_y);
            }
        } else if let Some(src) = get_res(h_src) {
            let effective_y = if src.dirty_aperture_full {
                None
            } else {
                dirty_y_range
            };
            sync_virgl_to_aperture_via_lock2(dev, src, effective_y);
        }

        if let Some(src) = get_res(h_src) {
            if !dev.dxgi_callbacks.is_null()
                && !dev.h_rt_device.is_null()
                && !p.pDXGIContext.is_null()
                && src.km_alloc_handle != 0
            {
                if let Some(present_cb_fn) = (*dev.dxgi_callbacks).pfnPresentCb {
                    let mut present_cb: DXGIDDICB_PRESENT = core::mem::zeroed();
                    present_cb.hSrcAllocation = src.km_alloc_handle;
                    present_cb.hDstAllocation = dst_km_alloc;
                    present_cb.pDXGIContext = p.pDXGIContext;
                    present_cb.hContext = dev.h_kmt_context;
                    let hr = present_cb_fn(dev.h_rt_device, &mut present_cb);
                    if hr == S_OK {
                        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CB_OK, 0, 0);
                    } else {
                        dev.report_diag(viogpu_abi::umd_diag_flags::PRESENT_CB_FAIL, hr as u32, 0);
                    }
                    if dev.diag_log_lines < 24 {
                        let line = format!(
                            "PRS1 c{} s={} d={} {}x{} dr={} hr={:X}",
                            dev.ctx_id,
                            src.host_res_id,
                            dst_info.map_or(0, |x| x.1),
                            src.width,
                            src.height,
                            p.DirtyRects,
                            hr as u32
                        );
                        dev.log_trace(&line);
                    }
                    if hr == D3DDDIERR_DEVICEREMOVED
                        || hr == DXGI_ERROR_DEVICE_REMOVED
                        || hr == DXGI_ERROR_DEVICE_RESET
                        || hr == DXGI_DDI_ERR_WASSTILLDRAWING
                    {
                        return hr;
                    }
                }
            }
            let (flush_id, flush_w, flush_h, should_flush) = match dst_info {
                Some((_, dst_host_id, dst_w, dst_h, true, _)) if dst_host_id != 0 => {
                    (dst_host_id, dst_w.max(1), dst_h.max(1), true)
                }
                _ => (
                    src.host_res_id,
                    src.width.max(1),
                    src.height.max(1),
                    src.is_scanout_primary,
                ),
            };
            if should_flush && flush_id != 0 {
                let rect = VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: flush_w,
                    height: flush_h,
                };
                let _ = escape_flush_scanout(dev.transport.as_mut(), 0, flush_id, rect);
            }
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_blt1(args: *mut DXGI_DDI_ARG_BLT1) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let b = &*args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: b.hDevice as PVOID,
    };
    let h_dst = D3D10DDI_HRESOURCE {
        pDrvPrivate: b.hDstResource as PVOID,
    };
    let h_src = D3D10DDI_HRESOURCE {
        pDrvPrivate: b.hSrcResource as PVOID,
    };
    if let (Some(dev), Some(dst), Some(src)) = (get_dev(h_dev), get_res(h_dst), get_res(h_src)) {
        let sx = b.SrcLeft.min(src.width.saturating_sub(1));
        let sy = b.SrcTop.min(src.height.saturating_sub(1));
        let src_w = if b.SrcRight > b.SrcLeft {
            b.SrcRight - b.SrcLeft
        } else {
            src.width.saturating_sub(sx)
        };
        let src_h = if b.SrcBottom > b.SrcTop {
            b.SrcBottom - b.SrcTop
        } else {
            src.height.saturating_sub(sy)
        };
        let dst_w = if b.DstRight > b.DstLeft {
            b.DstRight - b.DstLeft
        } else {
            dst.width.saturating_sub(b.DstLeft)
        };
        let dst_h = if b.DstBottom > b.DstTop {
            b.DstBottom - b.DstTop
        } else {
            dst.height.saturating_sub(b.DstTop)
        };
        let w = src_w
            .min(dst_w)
            .min(src.width.saturating_sub(sx))
            .min(dst.width.saturating_sub(b.DstLeft))
            .max(1);
        let h = src_h
            .min(dst_h)
            .min(src.height.saturating_sub(sy))
            .min(dst.height.saturating_sub(b.DstTop))
            .max(1);
        if dst.host_res_id != 0 && src.host_res_id != 0 {
            let dst_mips = dst.mip_levels.max(1);
            let src_mips = src.mip_levels.max(1);
            let dst_level = b.DstSubresource % dst_mips;
            let dst_layer = b.DstSubresource / dst_mips;
            let src_level = b.SrcSubresource % src_mips;
            let src_layer = b.SrcSubresource / src_mips;
            dev.encoder.resource_copy_region(
                dst.host_res_id,
                dst_level,
                b.DstLeft,
                b.DstTop,
                dst_layer,
                src.host_res_id,
                src_level,
                sx,
                sy,
                src_layer,
                w,
                h,
                1,
            );
            dst.mark_dirty_read_rect(b.DstLeft, b.DstTop, w, h);
            dst.mark_dirty_aperture_rect(b.DstLeft, b.DstTop, w, h);
        }
        let _ = dev.flush();
        sync_virgl_to_aperture_via_lock2(dev, dst, Some((b.DstTop, b.DstTop.saturating_add(h))));
    }
    S_OK
}

unsafe extern "system" fn dxgi_offer_resources(args: *mut DXGI_DDI_ARG_OFFERRESOURCES) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let o = &*args;
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: o.hDevice as PVOID,
    };
    if let Some(dev) = get_dev(h_dev) {
        if !o.pResources.is_null()
            && o.Resources > 0
            && !dev.kt_callbacks.is_null()
            && !dev.h_rt_device.is_null()
        {
            if let Some(offer_cb) = (*dev.kt_callbacks).pfnOfferAllocationsCb {
                let mut allocs = Vec::with_capacity(o.Resources as usize);
                for i in 0..(o.Resources as usize) {
                    let h_res = D3D10DDI_HRESOURCE {
                        pDrvPrivate: *o.pResources.add(i) as PVOID,
                    };
                    if let Some(r) = get_res(h_res) {
                        if r.km_alloc_handle != 0 {
                            allocs.push(r.km_alloc_handle);
                        }
                    }
                }
                if !allocs.is_empty() {
                    let req = D3DDDICB_OFFERALLOCATIONS {
                        pResources: core::ptr::null(),
                        HandleList: allocs.as_ptr(),
                        NumAllocations: allocs.len() as UINT,
                        Priority: o.Priority,
                    };
                    let _ = offer_cb(dev.h_rt_device, &req);
                }
            }
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_reclaim_resources(
    args: *mut DXGI_DDI_ARG_RECLAIMRESOURCES,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let r = &*args;
    if !r.pDiscarded.is_null() {
        for i in 0..(r.Resources as usize) {
            *r.pDiscarded.add(i) = 0;
        }
    }
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: r.hDevice as PVOID,
    };
    if let Some(dev) = get_dev(h_dev) {
        if !r.pResources.is_null()
            && r.Resources > 0
            && !dev.kt_callbacks.is_null()
            && !dev.h_rt_device.is_null()
        {
            let mut allocs = Vec::with_capacity(r.Resources as usize);
            let mut indices = Vec::with_capacity(r.Resources as usize);
            for i in 0..(r.Resources as usize) {
                let h_res = D3D10DDI_HRESOURCE {
                    pDrvPrivate: *r.pResources.add(i) as PVOID,
                };
                if let Some(res) = get_res(h_res) {
                    if res.km_alloc_handle != 0 {
                        allocs.push(res.km_alloc_handle);
                        indices.push(i);
                    }
                }
            }
            if !allocs.is_empty() {
                let mut discarded = vec![0i32; allocs.len()];
                let kt = &*dev.kt_callbacks;
                if dev.interface_version >= D3DWDDM2_0_DDI_INTERFACE_VERSION
                    && dev.h_paging_queue != 0
                {
                    if let Some(reclaim2) = kt.pfnReclaimAllocations2Cb {
                        let mut req = D3DDDICB_RECLAIMALLOCATIONS2 {
                            PagingQueue: dev.h_paging_queue,
                            NumAllocations: allocs.len() as UINT,
                            pResources: core::ptr::null(),
                            HandleList: allocs.as_ptr(),
                            pDiscarded: discarded.as_mut_ptr(),
                            PagingFenceValue: 0,
                        };
                        let rhr = reclaim2(dev.h_rt_device, &mut req);
                        if (rhr == 0x0000_0103 || rhr == (0x8000_000Au32 as i32))
                            && req.PagingFenceValue != 0
                        {
                            dev.note_paging_fence(req.PagingFenceValue);
                        }
                    }
                } else if let Some(reclaim1) = kt.pfnReclaimAllocationsCb {
                    let req = D3DDDICB_RECLAIMALLOCATIONS {
                        pResources: core::ptr::null(),
                        HandleList: allocs.as_ptr(),
                        pDiscarded: discarded.as_mut_ptr(),
                        NumAllocations: allocs.len() as UINT,
                    };
                    let _ = reclaim1(dev.h_rt_device, &req);
                }
                if !r.pDiscarded.is_null() {
                    for (k, &orig_idx) in indices.iter().enumerate() {
                        *r.pDiscarded.add(orig_idx) = discarded[k];
                    }
                }
            }
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_trim_residency_set(
    args: *mut DXGI_DDI_ARG_TRIMRESIDENCYSET,
) -> HRESULT {
    if !args.is_null() {
        let t = &*args;
        let h_dev = D3D10DDI_HDEVICE {
            pDrvPrivate: t.hDevice as PVOID,
        };
        if let Some(dev) = get_dev(h_dev) {
            let _ = dev.flush();
        }
    }
    S_OK
}

unsafe extern "system" fn dxgi_check_present_duration_support(
    args: *mut DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    // Report standard 60 Hz frame duration (16.6667 ms = 166,667 x 100ns units).
    (*args).ClosestSmallerDuration = 166_667;
    (*args).ClosestLargerDuration = 166_667;
    S_OK
}

unsafe extern "system" fn dxgi_get_multiplane_overlay_caps(
    args: *mut DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    (*args).MultiplaneOverlayCaps.MaxPlanes = 1;
    (*args).MultiplaneOverlayCaps.NumCapabilityGroups = 0;
    S_OK
}

unsafe extern "system" fn dxgi_get_multiplane_overlay_group_caps(
    args: *mut DXGI_DDI_ARG_GETMULTIPLANEOVERLAYGROUPCAPS,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    (*args).MultiplaneOverlayGroupCaps = DXGI_DDI_MULTIPLANE_OVERLAY_GROUP_CAPS {
        NumPlanes: 1,
        MaxStretchFactor: 1.0,
        MaxShrinkFactor: 1.0,
        OverlayCaps: 0,
        StereoCaps: 0,
    };
    S_OK
}

unsafe extern "system" fn dxgi_check_multiplane_overlay_support(
    args: *mut DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYSUPPORT,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    (*args).Supported = 0;
    S_OK
}

unsafe extern "system" fn dxgi_check_multiplane_overlay_color_space_support(
    args: *mut DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    (*args).Supported = 0;
    S_OK
}

unsafe extern "system" fn dxgi_present_multiplane_overlay(_args: PVOID) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

unsafe extern "system" fn dxgi_present_multiplane_overlay1(_args: PVOID) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

/// Maps a WDDM 2.0 KMD allocation into GPU virtual address space and makes it resident
/// via `pfnMapGpuVirtualAddressCb` and `pfnMakeResidentCb`.
unsafe fn wddm2_bind_gpuva_and_residency(dev: &mut UmdDevice, res: &mut UmdResource) {
    if dev.interface_version < D3DWDDM2_0_DDI_INTERFACE_VERSION
        || res.km_alloc_handle == 0
        || dev.kt_callbacks.is_null()
        || dev.h_rt_device.is_null()
    {
        return;
    }
    let kt = &*dev.kt_callbacks;
    if let Some(map_va) = kt.pfnMapGpuVirtualAddressCb {
        let pages = (res.byte_size.div_ceil(4096).max(1)) as u64;
        let mut req = D3DDDI_MAPGPUVIRTUALADDRESS {
            hPagingQueue: dev.h_paging_queue,
            BaseAddress: 0,
            MinimumAddress: 0,
            MaximumAddress: 0,
            hAllocation: res.km_alloc_handle,
            OffsetInPages: 0,
            SizeInPages: pages,
            Protection: 1, // Write = 1
            DriverProtection: 0,
            Reserved0: 0,
            Reserved1: 0,
            VirtualAddress: 0,
            PagingFenceValue: 0,
        };
        let hr = map_va(dev.h_rt_device, &mut req);
        // S_OK (0), STATUS_PENDING (0x103), or E_PENDING (0x8000000A) all return a valid GPU VA.
        if (hr == S_OK || hr == 0x0000_0103 || hr == (0x8000_000Au32 as i32))
            && req.VirtualAddress != 0
        {
            res.gpu_va = req.VirtualAddress;
            res.gpu_va_size = pages * 4096;
            if hr != S_OK && req.PagingFenceValue != 0 {
                dev.note_paging_fence(req.PagingFenceValue);
            }
        }
    }
    if dev.h_paging_queue != 0 {
        if let Some(make_res) = kt.pfnMakeResidentCb {
            let handles = [res.km_alloc_handle];
            let mut req = D3DDDI_MAKERESIDENT {
                hPagingQueue: dev.h_paging_queue,
                NumAllocations: 1,
                AllocationList: handles.as_ptr(),
                PriorityList: core::ptr::null(),
                Flags: 0,
                PagingFenceValue: 0,
                NumBytesToTrim: 0,
            };
            let hr = make_res(dev.h_rt_device, &mut req);
            if hr == S_OK || hr == 0x0000_0103 || hr == (0x8000_000Au32 as i32) {
                res.is_resident = true;
                if hr != S_OK && req.PagingFenceValue != 0 {
                    dev.note_paging_fence(req.PagingFenceValue);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// D3D11 Resource, Map/Unmap, UpdateSubresource, and Copy DDI Implementations
// ---------------------------------------------------------------------------

unsafe extern "system" fn umd_calc_private_resource_size(
    _h_dev: D3D10DDI_HDEVICE,
    _args: PVOID,
) -> SIZE_T {
    size_of::<*mut UmdResource>()
}

unsafe extern "system" fn umd_create_resource(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D11DDIARG_CREATERESOURCE,
    h_res: D3D10DDI_HRESOURCE,
    h_rt_res: D3D10DDI_HRTRESOURCE,
) {
    if args.is_null() || h_res.pDrvPrivate.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        *(h_res.pDrvPrivate as *mut *mut UmdResource) = core::ptr::null_mut();
        return;
    };

    let desc = &*args;
    let is_primary = !desc.pPrimaryDesc.is_null();
    let mandatory_scanout = if is_primary {
        let pflags = (*desc.pPrimaryDesc).Flags;
        (pflags & (DXGI_DDI_PRIMARY_OPTIONAL | DXGI_DDI_PRIMARY_INDIRECT)) == 0
    } else {
        false
    };
    if is_primary && !mandatory_scanout {
        // Optional/indirect primaries (windowed / RDP indirect swapchains) use copy/blt presentation.
        (*desc.pPrimaryDesc).DriverFlags |= DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT;
    }

    let (raw_w, raw_h, raw_d) = if !desc.pMipInfoList.is_null() {
        let m0 = &*desc.pMipInfoList;
        (
            m0.TexelWidth.max(1),
            m0.TexelHeight.max(1),
            m0.TexelDepth.max(1),
        )
    } else {
        (1, 1, 1)
    };

    let raw_target = map_d3d11_dimension(desc.ResourceDimension);
    let array_size = if raw_target == PipeTextureTarget::Buffer {
        1u32
    } else if raw_target == PipeTextureTarget::TextureCube {
        if desc.ArraySize > 6 {
            desc.ArraySize
        } else {
            6u32
        }
    } else {
        desc.ArraySize.max(1)
    };
    let target = match raw_target {
        PipeTextureTarget::Texture1d if array_size > 1 => PipeTextureTarget::Texture1dArray,
        PipeTextureTarget::Texture2d if array_size > 1 => PipeTextureTarget::Texture2dArray,
        PipeTextureTarget::TextureCube if array_size > 6 => PipeTextureTarget::TextureCubeArray,
        other => other,
    };
    let (width, height, depth) = match target {
        PipeTextureTarget::Buffer
        | PipeTextureTarget::Texture1d
        | PipeTextureTarget::Texture1dArray => (raw_w, 1u32, 1u32),
        PipeTextureTarget::Texture2d
        | PipeTextureTarget::Texture2dArray
        | PipeTextureTarget::TextureCube
        | PipeTextureTarget::TextureCubeArray => (raw_w, raw_h, 1u32),
        _ => (raw_w, raw_h, raw_d),
    };
    let dxgi_fmt = DxgiFormat::from_u32(desc.Format);
    // On OpenGL Core Profile (`virglrenderer`), `PIPE_FORMAT_A8_UNORM` degrades to single-channel
    // `GL_R8` (no alpha channel), breaking GPU RTV draws, alpha write masks, `DST_ALPHA` blending,
    // and clears in Direct2D/XAML (`LogonUI.exe`, `SystemSettings.exe`). Emulate `A8_UNORM` textures
    // on real `GL_RGBA8` (`R8G8B8A8Unorm`) with `[ZERO, ZERO, ZERO, W]` SRV swizzling while keeping
    // 1-BPP `A8_UNORM` CPU layouts.
    let emulated_a8 = target != PipeTextureTarget::Buffer && dxgi_fmt == DxgiFormat::A8Unorm;
    let pipe_fmt = if target == PipeTextureTarget::Buffer {
        PipeFormat::R8Unorm
    } else if emulated_a8 {
        PipeFormat::R8G8B8A8Unorm
    } else {
        match dxgi_fmt.to_pipe_format() {
            PipeFormat::None => fallback_pipe_format_for_dxgi(desc.Format),
            f => f,
        }
    };
    let (row_pitch, num_rows) = if target == PipeTextureTarget::Buffer {
        (width, 1u32)
    } else {
        let layout = dxgi_format_surface_layout(desc.Format, width, height);
        if target == PipeTextureTarget::Texture1d || target == PipeTextureTarget::Texture1dArray {
            (layout.row_pitch.max(1), 1u32)
        } else {
            (layout.row_pitch.max(1), layout.num_rows.max(1))
        }
    };
    let depth_pitch = row_pitch.saturating_mul(num_rows);
    let total_bytes = (depth_pitch as usize).saturating_mul(depth as usize).max(1);
    let pipe_bind = map_d3d11_bind_flags(desc.BindFlags, desc.ResourceDimension);

    let mip_levels = if target == PipeTextureTarget::Buffer {
        1u32
    } else {
        desc.MipLevels.max(1)
    };
    let last_level = mip_levels.saturating_sub(1);
    let nr_samples = if target != PipeTextureTarget::Buffer && desc.SampleDesc.Count > 1 {
        desc.SampleDesc.Count
    } else {
        0
    };

    let mut eff_nr_samples = nr_samples;
    let mut host_res_id = if dev.ctx_id != 0 {
        match escape_create_resource_3d_ex(
            dev.transport.as_mut(),
            dev.ctx_id,
            target as u32,
            pipe_fmt as u32,
            pipe_bind,
            width,
            height,
            depth,
            array_size,
            last_level,
            nr_samples,
        ) {
            Ok(id) if id != 0 => id,
            _ => {
                // Retry with conservative VirGL bind flags (preserving `nr_samples` first, then
                // falling back to single-sample only if the host rejects MSAA for this format).
                let is_depth = matches!(
                    pipe_fmt,
                    PipeFormat::Z16Unorm
                        | PipeFormat::Z32Float
                        | PipeFormat::S8UintZ24Unorm
                        | PipeFormat::Z24UnormS8Uint
                        | PipeFormat::Z32FloatS8X24Uint
                );
                let fallback_bind = if target == PipeTextureTarget::Buffer {
                    PipeBindFlags::VERTEX_BUFFER
                } else if is_depth {
                    PipeBindFlags::DEPTH_STENCIL | PipeBindFlags::SAMPLER_VIEW
                } else {
                    PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW
                };
                let retry_msaa = if nr_samples > 1 {
                    escape_create_resource_3d_ex(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        target as u32,
                        pipe_fmt as u32,
                        fallback_bind,
                        width,
                        height,
                        depth,
                        array_size,
                        last_level,
                        nr_samples,
                    )
                } else {
                    Err(viogpu_abi::ViogpuStatus::NotSupported)
                };
                match retry_msaa {
                    Ok(id) if id != 0 => id,
                    _ => {
                        eff_nr_samples = 0;
                        match escape_create_resource_3d_ex(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            target as u32,
                            pipe_fmt as u32,
                            fallback_bind,
                            width,
                            height,
                            depth,
                            array_size,
                            last_level,
                            0,
                        ) {
                            Ok(id) if id != 0 => id,
                            Err(st) => {
                                dev.report_diag(
                                    viogpu_abi::umd_diag_flags::CREATE_RES3D_FAIL,
                                    ((pipe_fmt as u32) << 16) | (((st as i32) as u32) & 0xFFFF),
                                    0,
                                );
                                0
                            }
                            Ok(_) => 0,
                        }
                    }
                }
            }
        }
    } else {
        0
    };

    // Register shareable, presentable, remote (RDP), cross-adapter, restricted, or primary surfaces
    // with `dxgkrnl.sys` via `pfnAllocateCb` so `IDXGIResource::GetSharedHandle`, NT shared handles,
    // cross-process `OpenResource`, and `DXGI_DDI_BASE_CALLBACKS::pfnPresentCb` work seamlessly.
    let is_present = (desc.BindFlags & D3D10_DDI_BIND_PRESENT) != 0 || is_primary;
    let is_shared = (desc.MiscFlags
        & (D3D10_DDI_RESOURCE_MISC_SHARED
            | D3D10_DDI_RESOURCE_MISC_DISCARD_ON_PRESENT
            | D3D11_DDI_RESOURCE_MISC_SHARED_KEYEDMUTEX
            | D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE
            | D3D10_DDI_RESOURCE_MISC_REMOTE
            | D3D11_1DDI_RESOURCE_MISC_RESTRICTED_CONTENT
            | D3D11_1DDI_RESOURCE_MISC_RESTRICT_SHARED_RESOURCE_DRIVER
            | D3DWDDM1_3DDI_RESOURCE_MISC_CROSS_ADAPTER
            | D3DWDDM2_0DDI_RESOURCE_MISC_DISPLAYABLE_SURFACE))
        != 0;
    let needs_aperture_sync = (desc.MiscFlags
        & (D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE | D3DWDDM1_3DDI_RESOURCE_MISC_CROSS_ADAPTER))
        != 0;
    let is_cpu_staging_or_dynamic = desc.Usage >= 2 || desc.MapFlags != 0;
    let want_dedicated_vram = !is_primary && !is_present && !is_shared && !is_cpu_staging_or_dynamic;
    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut km_resource_handle: D3DKMT_HANDLE = 0;
    let mut kmd_owns_host_res = false;

    // Register primaries, shared/present surfaces, and GPU 3D resources (>= 4 KiB) with
    // `dxgkrnl.sys` via `pfnAllocateCb` so shared handles, Present, GPU VA mapping, and
    // Windows Task Manager Dedicated/Shared GPU memory counters track live allocations accurately.
    if (is_primary || is_present || is_shared || total_bytes >= 4096)
        && !dev.kt_callbacks.is_null()
        && !dev.h_rt_device.is_null()
    {
        if let Some(alloc_cb_fn) = (*dev.kt_callbacks).pfnAllocateCb {
            let mut alloc_flags = if want_dedicated_vram {
                viogpu_abi::alloc_flags::DEDICATED_VRAM
            } else {
                0
            };
            if emulated_a8 {
                alloc_flags |= viogpu_abi::alloc_flags::EMULATED_A8_AS_RGBA8;
            }
            let mut priv_data = viogpu_abi::ViogpuAllocationPrivateData {
                magic: viogpu_abi::VIOGPU_ABI_MAGIC,
                version: viogpu_abi::VIOGPU_ABI_VERSION,
                flags: alloc_flags,
                target: target as u32,
                pipe_format: pipe_fmt as u32,
                bind_flags: pipe_bind,
                width,
                height,
                depth,
                array_size: desc.ArraySize.max(1),
                mip_levels: desc.MipLevels.max(1),
                sample_count: eff_nr_samples,
                pitch: row_pitch,
                is_primary: u32::from(mandatory_scanout),
                is_3d: 1,
                is_blob: 0,
                blob_mem: 0,
                blob_flags: 0,
                blob_id: 0,
                byte_size: total_bytes as u64,
                host_res_id,
                ctx_id: dev.ctx_id,
            };

            // Use `D3DDDI_ALLOCATIONINFO2` (96 bytes; prefix 0..40 is identical to `D3DDDI_ALLOCATIONINFO`)
            // so both WDDM 1.x and WDDM 2.0 runtimes can safely read/write the single allocation entry.
            let mut alloc_info: D3DDDI_ALLOCATIONINFO2 = core::mem::zeroed();
            alloc_info.pPrivateDriverData =
                (&mut priv_data as *mut viogpu_abi::ViogpuAllocationPrivateData) as PVOID;
            alloc_info.PrivateDriverDataSize =
                size_of::<viogpu_abi::ViogpuAllocationPrivateData>() as UINT;

            let mut alloc_cb = D3DDDICB_ALLOCATE {
                pPrivateDriverData: core::ptr::null(),
                PrivateDriverDataSize: 0,
                hResource: h_rt_res.handle,
                hKMResource: 0,
                NumAllocations: 1,
                pAllocationInfo: (&mut alloc_info as *mut D3DDDI_ALLOCATIONINFO2)
                    as *mut D3DDDI_ALLOCATIONINFO,
            };

            let mut hr = if is_primary && mandatory_scanout {
                alloc_info.VidPnSourceId = (*desc.pPrimaryDesc).VidPnSourceId;
                alloc_info.Flags = 1; // Primary scanout allocation for DWM / fullscreen flip
                let primary_hr = alloc_cb_fn(dev.h_rt_device, &mut alloc_cb);
                if primary_hr != S_OK {
                    alloc_info.VidPnSourceId = 0;
                    alloc_info.Flags = 0;
                    let fallback_hr = alloc_cb_fn(dev.h_rt_device, &mut alloc_cb);
                    if fallback_hr == S_OK {
                        (*desc.pPrimaryDesc).DriverFlags |= DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT;
                    }
                    fallback_hr
                } else {
                    primary_hr
                }
            } else {
                let non_primary_hr = alloc_cb_fn(dev.h_rt_device, &mut alloc_cb);
                if non_primary_hr != S_OK && is_primary {
                    alloc_info.VidPnSourceId = (*desc.pPrimaryDesc).VidPnSourceId;
                    alloc_info.Flags = 1;
                    alloc_cb_fn(dev.h_rt_device, &mut alloc_cb)
                } else {
                    non_primary_hr
                }
            };
            let _ = &mut hr;
            if hr == S_OK && alloc_info.hAllocation != 0 {
                km_alloc_handle = alloc_info.hAllocation;
                km_resource_handle = alloc_cb.hKMResource;
                if host_res_id == 0 && priv_data.host_res_id != 0 {
                    host_res_id = priv_data.host_res_id;
                    if dev.ctx_id != 0 {
                        let _ = escape_attach_resource(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            host_res_id,
                        );
                    }
                }
                kmd_owns_host_res = true;
            } else {
                dev.report_diag(viogpu_abi::umd_diag_flags::ALLOC_CB_FAIL, hr as u32, 0);
                if umd_trace_enabled() {
                    eprintln!(
                        "[viogpu3d_umd] pfnAllocateCb returned 0x{:08X} (w={} h={} primary={} mandatory={} present={} shared={})",
                        hr as u32, width, height, is_primary, mandatory_scanout, is_present, is_shared
                    );
                }
            }
        }
    }

    let mut shadow = ShadowBuffer::new();
    let mut uploaded_inline_buffer = false;
    if !desc.pInitialDataUP.is_null() {
        let init = &*desc.pInitialDataUP;
        if !init.pSysMem.is_null() {
            let src_ptr = init.pSysMem as *const u8;
            if target == PipeTextureTarget::Buffer
                && !is_cpu_staging_or_dynamic
                && host_res_id != 0
                && (width as usize) <= 40 * 1024
            {
                // Fast zero-shadow path for GPU-only static/default buffers (<= 40 KiB):
                // encode inline write straight from `pInitialDataUP.pSysMem` without allocating
                // or retaining a CPU shadow copy.
                let init_bytes = core::slice::from_raw_parts(src_ptr, width as usize);
                dev.encoder.resource_inline_write(
                    host_res_id,
                    0,
                    0,
                    width,
                    0,
                    0,
                    0,
                    0,
                    width,
                    1,
                    1,
                    init_bytes,
                );
                dev.maybe_auto_flush();
                uploaded_inline_buffer = true;
            } else {
                shadow.resize_payload(total_bytes.clamp(16, 128 * 1024 * 1024));
                if target == PipeTextureTarget::Buffer {
                    // Never read past `width` bytes even when `shadow` is padded to 16 bytes.
                    let copy_len = (width as usize).min(shadow.len());
                    if copy_len > 0 {
                        core::ptr::copy_nonoverlapping(src_ptr, shadow.as_mut_ptr(), copy_len);
                    }
                } else {
                    let rp = row_pitch as usize;
                    let src_pitch = if init.SysMemPitch > 0 {
                        init.SysMemPitch as usize
                    } else {
                        rp
                    };
                    let copy_row = rp.min(src_pitch);
                    let src_slice_pitch = if init.SysMemSlicePitch > 0 {
                        init.SysMemSlicePitch as usize
                    } else {
                        src_pitch.saturating_mul(num_rows as usize)
                    };
                    let dst_slice_pitch = depth_pitch as usize;
                    for z in 0..(depth as usize) {
                        let dst_z = z.saturating_mul(dst_slice_pitch);
                        let src_z = z.saturating_mul(src_slice_pitch);
                        for y in 0..(num_rows as usize) {
                            let dst_off = dst_z.saturating_add(y.saturating_mul(rp));
                            let src_off = src_z.saturating_add(y.saturating_mul(src_pitch));
                            if copy_row > 0 && dst_off + copy_row <= shadow.len() {
                                core::ptr::copy_nonoverlapping(
                                    src_ptr.add(src_off),
                                    shadow.as_mut_ptr().add(dst_off),
                                    copy_row,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let mut res = Box::new(UmdResource {
        host_res_id,
        h_rt_res: h_rt_res.handle,
        km_alloc_handle,
        km_resource_handle,
        kmd_owns_host_res,
        is_dedicated_vram: want_dedicated_vram,
        is_cpu_mappable: is_cpu_staging_or_dynamic,
        gpu_va: 0,
        gpu_va_size: 0,
        is_resident: false,
        hw_protected: false,
        is_scanout_primary: mandatory_scanout,
        is_present,
        is_shared,
        is_opened: false,
        needs_aperture_sync,
        aperture_synced_once: false,
        dirty_aperture_full: true,
        dirty_aperture_box: None,
        has_downloaded_once: false,
        dirty_read_full: true,
        dirty_read_box: None,
        dimension: desc.ResourceDimension,
        target,
        raw_dxgi_format: desc.Format,
        dxgi_format: dxgi_fmt,
        pipe_format: pipe_fmt,
        width,
        height,
        depth,
        mip_levels,
        array_size,
        nr_samples: eff_nr_samples,
        num_rows,
        row_pitch,
        depth_pitch,
        byte_size: total_bytes,
        shadow,
        mapped_for_write: false,
        mapped_subresource: 0,
        subres_shadow: Vec::new(),
        subres_row_pitch: 0,
        subres_depth_pitch: 0,
        subres_mip_w: 0,
        subres_mip_h: 0,
        uploaded_snapshot: Vec::new(),
        byte_stride: desc.ByteStride,
        primary_tbo_key: None,
        tbo_alias_res: Vec::new(),
    });

    wddm2_bind_gpuva_and_residency(dev, &mut res);
    if dev.diag_log_lines < 24
        && (res.is_present || res.is_shared || res.is_scanout_primary)
        && res.width >= 64
    {
        let line = format!(
            "CRES c{} r{} {}x{} df={} pf={} b={:X} p={} m={} s={} km={:X}",
            dev.ctx_id,
            res.host_res_id,
            res.width,
            res.height,
            res.raw_dxgi_format,
            res.pipe_format as u32,
            desc.BindFlags,
            u8::from(res.is_present),
            u8::from(res.is_scanout_primary),
            u8::from(res.is_shared),
            res.km_alloc_handle
        );
        dev.log_trace(&line);
    }

    if !desc.pInitialDataUP.is_null() && res.host_res_id != 0 {
        if !uploaded_inline_buffer {
            upload_resource_to_host(dev, &mut res);
            // Release CPU shadow backing immediately for GPU-only (`DEFAULT`/`IMMUTABLE`) resources
            // so static textures and vertex buffers never double resident RAM footprint.
            if !res.is_cpu_mappable {
                res.shadow.release();
            }
        }

        // Upload any additional mip levels / array slices provided in `pInitialDataUP[1..]`.
        let total_subresources = mip_levels.saturating_mul(array_size);
        if total_subresources > 1 && target != PipeTextureTarget::Buffer {
            for sub in 1..total_subresources {
                let init = &*desc.pInitialDataUP.add(sub as usize);
                if init.pSysMem.is_null() {
                    continue;
                }
                let level = sub % mip_levels;
                let layer = sub / mip_levels;
                let mip_w = (width >> level).max(1);
                let mip_h = if target == PipeTextureTarget::Texture1d
                    || target == PipeTextureTarget::Texture1dArray
                {
                    1
                } else {
                    (height >> level).max(1)
                };
                let mip_layout = dxgi_format_surface_layout(desc.Format, mip_w, mip_h);
                let mip_rp = mip_layout.row_pitch.max(1) as usize;
                let mip_rows = if target == PipeTextureTarget::Texture1d
                    || target == PipeTextureTarget::Texture1dArray
                {
                    1usize
                } else {
                    mip_layout.num_rows.max(1) as usize
                };
                let src_p = if init.SysMemPitch > 0 {
                    init.SysMemPitch as usize
                } else {
                    mip_rp
                };
                if res.is_emulated_r1() {
                    upload_r1_rect_to_r8_host(
                        dev,
                        res.host_res_id,
                        level,
                        layer,
                        0,
                        0,
                        mip_w,
                        mip_h,
                        init.pSysMem as *const u8,
                        src_p,
                    );
                    continue;
                }
                if res.is_emulated_a8() {
                    upload_a8_rect_to_rgba8_host(
                        dev,
                        res.host_res_id,
                        level,
                        layer,
                        0,
                        0,
                        mip_w,
                        mip_h,
                        init.pSysMem as *const u8,
                        src_p,
                    );
                    continue;
                }
                let copy_row = mip_rp.min(src_p);
                let mut packed = vec![0u8; mip_rp.saturating_mul(mip_rows)];
                let src_ptr = init.pSysMem as *const u8;
                for y in 0..mip_rows {
                    if copy_row > 0 {
                        core::ptr::copy_nonoverlapping(
                            src_ptr.add(y.saturating_mul(src_p)),
                            packed.as_mut_ptr().add(y.saturating_mul(mip_rp)),
                            copy_row,
                        );
                    }
                }
                let box3d = VirtioGpuBox {
                    x: 0,
                    y: 0,
                    z: layer,
                    w: mip_w,
                    h: mip_h,
                    d: 1,
                };
                if let Ok(fence) = escape_transfer_to_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    res.host_res_id,
                    box3d,
                    0,
                    level,
                    mip_rp as u32,
                    packed.len() as u32,
                    &packed,
                ) {
                    // Only wait when another subresource follows and will reuse backing offset 0.
                    if fence != 0 && sub + 1 < total_subresources {
                        let _ = escape_wait_fence(dev.transport.as_mut(), fence, 2000);
                    }
                }
            }
        }
    }

    *(h_res.pDrvPrivate as *mut *mut UmdResource) = Box::into_raw(res);
}

unsafe extern "system" fn umd_open_resource(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D10DDIARG_OPENRESOURCE,
    h_res: D3D10DDI_HRESOURCE,
    h_rt_res: D3D10DDI_HRTRESOURCE,
) {
    if h_res.pDrvPrivate.is_null() {
        return;
    }

    let mut host_res_id = 0u32;
    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut km_resource_handle: D3DKMT_HANDLE = 0;
    let mut kmd_owns_host_res = false;
    let mut is_dedicated_vram = false;
    let mut is_primary = false;
    let mut target = PipeTextureTarget::Texture2d;
    let mut pipe_format = PipeFormat::B8G8R8A8Unorm;
    let mut dxgi_format = DxgiFormat::B8G8R8A8Unorm;
    let mut width = 256u32;
    let mut height = 256u32;
    let mut depth = 1u32;
    let mut mip_levels = 1u32;
    let mut array_size = 1u32;
    let mut nr_samples = 0u32;
    let mut num_rows = 256u32;
    let mut row_pitch = width * 4;
    let mut depth_pitch = row_pitch * height;
    let mut byte_size = depth_pitch as usize;
    let mut opened_from_priv_data = false;

    if !args.is_null() {
        let oa = &*args;
        km_resource_handle = oa.hKMResource.handle;
        if oa.NumAllocations >= 1 && !oa.pOpenAllocationInfo.is_null() {
            // Element `[0]` has identical field offsets in `D3DDDI_OPENALLOCATIONINFO` and
            // `D3DDDI_OPENALLOCATIONINFO2`.
            let info0 = &*oa.pOpenAllocationInfo;
            km_alloc_handle = info0.hAllocation;
            if !info0.pPrivateDriverData.is_null()
                && (info0.PrivateDriverDataSize as usize)
                    >= size_of::<viogpu_abi::ViogpuAllocationPrivateData>()
            {
                let priv_data = core::ptr::read_unaligned(
                    info0.pPrivateDriverData as *const viogpu_abi::ViogpuAllocationPrivateData,
                );
                if priv_data.magic == viogpu_abi::VIOGPU_ABI_MAGIC {
                    opened_from_priv_data = true;
                    host_res_id = priv_data.host_res_id;
                    is_dedicated_vram = (priv_data.flags & viogpu_abi::alloc_flags::DEDICATED_VRAM) != 0;
                    is_primary = priv_data.is_primary != 0;
                    target = PipeTextureTarget::from_u32(priv_data.target);
                    let is_emulated_a8 =
                        (priv_data.flags & viogpu_abi::alloc_flags::EMULATED_A8_AS_RGBA8) != 0;
                    pipe_format =
                        PipeFormat::from_u32(priv_data.pipe_format).unwrap_or(PipeFormat::B8G8R8A8Unorm);
                    dxgi_format = if is_emulated_a8 {
                        DxgiFormat::A8Unorm
                    } else {
                        pipe_format.to_dxgi_format()
                    };
                    width = priv_data.width.max(1);
                    height = priv_data.height.max(1);
                    depth = priv_data.depth.max(1);
                    mip_levels = priv_data.mip_levels.max(1);
                    array_size = priv_data.array_size.max(1);
                    nr_samples = if priv_data.sample_count > 1 {
                        priv_data.sample_count
                    } else {
                        0
                    };
                    let bpp = if is_emulated_a8 {
                        1u32
                    } else {
                        pipe_format.bytes_per_pixel().max(1)
                    };
                    let (calc_rp, calc_rows) = if target == PipeTextureTarget::Buffer {
                        (width, 1u32)
                    } else if pipe_format.is_block_compressed() {
                        (
                            width.div_ceil(4).max(1).saturating_mul(bpp),
                            height.div_ceil(4).max(1),
                        )
                    } else {
                        (width.saturating_mul(bpp), height)
                    };
                    num_rows = calc_rows;
                    row_pitch = if priv_data.pitch > 0 {
                        priv_data.pitch
                    } else {
                        calc_rp
                    };
                    depth_pitch = row_pitch.saturating_mul(num_rows);
                    byte_size = if priv_data.byte_size > 0 {
                        priv_data.byte_size as usize
                    } else {
                        (depth_pitch as usize).saturating_mul(depth as usize).max(1)
                    };
                    kmd_owns_host_res = true;

                    if host_res_id != 0 {
                        if let Some(dev) = get_dev(h_dev) {
                            if dev.ctx_id != 0 {
                                let _ = escape_attach_resource(
                                    dev.transport.as_mut(),
                                    dev.ctx_id,
                                    host_res_id,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    if !opened_from_priv_data {
        host_res_id = if let Some(dev) = get_dev(h_dev) {
            if dev.ctx_id != 0 {
                escape_create_resource_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    PipeTextureTarget::Texture2d as u32,
                    PipeFormat::B8G8R8A8Unorm as u32,
                    PipeBindFlags::RENDER_TARGET
                        | PipeBindFlags::SAMPLER_VIEW
                        | PipeBindFlags::SHARED,
                    width,
                    height,
                    1,
                )
                .unwrap_or(0)
            } else {
                0
            }
        } else {
            0
        };
    }

    let dimension = match target {
        PipeTextureTarget::Buffer => D3D10DDIRESOURCE_BUFFER,
        PipeTextureTarget::Texture1d | PipeTextureTarget::Texture1dArray => {
            D3D10DDIRESOURCE_TEXTURE1D
        }
        PipeTextureTarget::Texture3d => D3D10DDIRESOURCE_TEXTURE3D,
        PipeTextureTarget::TextureCube | PipeTextureTarget::TextureCubeArray => {
            D3D10DDIRESOURCE_TEXTURECUBE
        }
        _ => D3D10DDIRESOURCE_TEXTURE2D,
    };

    let mut res = Box::new(UmdResource {
        host_res_id,
        h_rt_res: h_rt_res.handle,
        km_alloc_handle,
        km_resource_handle,
        kmd_owns_host_res,
        is_dedicated_vram,
        is_cpu_mappable: false,
        gpu_va: 0,
        gpu_va_size: 0,
        is_resident: false,
        hw_protected: false,
        is_scanout_primary: is_primary,
        is_present: true,
        is_shared: true,
        is_opened: true,
        needs_aperture_sync: false,
        aperture_synced_once: false,
        dirty_aperture_full: true,
        dirty_aperture_box: None,
        has_downloaded_once: false,
        dirty_read_full: true,
        dirty_read_box: None,
        dimension,
        target,
        raw_dxgi_format: dxgi_format as u32,
        dxgi_format,
        pipe_format,
        width,
        height,
        depth,
        mip_levels,
        array_size,
        nr_samples,
        num_rows,
        row_pitch,
        depth_pitch,
        byte_size,
        shadow: ShadowBuffer::new(),
        mapped_for_write: false,
        mapped_subresource: 0,
        subres_shadow: Vec::new(),
        subres_row_pitch: 0,
        subres_depth_pitch: 0,
        subres_mip_w: 0,
        subres_mip_h: 0,
        uploaded_snapshot: Vec::new(),
        byte_stride: 0,
        primary_tbo_key: None,
        tbo_alias_res: Vec::new(),
    });
    if let Some(dev) = get_dev(h_dev) {
        wddm2_bind_gpuva_and_residency(dev, &mut res);
        if opened_from_priv_data && res.host_res_id != 0 {
            dev.report_diag(viogpu_abi::umd_diag_flags::OPEN_RES_PRIV_OK, 0, 2);
        } else {
            dev.report_diag(viogpu_abi::umd_diag_flags::OPEN_RES_FALLBACK, 0, 2);
        }
        if dev.diag_log_lines < 24 {
            let line = format!(
                "OPEN c{} r{} {}x{} pf={} km={:X} ok={}",
                dev.ctx_id,
                res.host_res_id,
                res.width,
                res.height,
                res.pipe_format as u32,
                res.km_alloc_handle,
                u8::from(opened_from_priv_data)
            );
            dev.log_trace(&line);
        }
    }
    *(h_res.pDrvPrivate as *mut *mut UmdResource) = Box::into_raw(res);
}

unsafe extern "system" fn umd_destroy_resource(
    h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
) {
    if h_res.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_res.pDrvPrivate as *mut *mut UmdResource;
    let ptr = *slot;
    if !ptr.is_null() {
        let res = Box::from_raw(ptr);
        *slot = core::ptr::null_mut();
        if let Some(dev) = get_dev(h_dev) {
            const ALL_STAGES: [PipeShaderType; 6] = [
                PipeShaderType::Vertex,
                PipeShaderType::Fragment,
                PipeShaderType::Geometry,
                PipeShaderType::TessCtrl,
                PipeShaderType::TessEval,
                PipeShaderType::Compute,
            ];
            dev.dirty_aperture_resources.retain(|&p| p != ptr);
            // Scrub ALL SRV handles referencing the destroyed resource AND emit host unbinds
            // before destroying/detaching the resource so virglrenderer never references freed textures.
            let dead_srvs: Vec<u32> = dev
                .srv_metas
                .iter()
                .filter_map(|(&srv_h, meta)| if meta.res_ptr == ptr { Some(srv_h) } else { None })
                .collect();
            let mut srv_stages_dirty = [false; 6];
            for &srv_h in &dead_srvs {
                for stage_idx in 0..6 {
                    for slot in dev.bound_srvs[stage_idx].iter_mut() {
                        if *slot == srv_h {
                            *slot = 0;
                            srv_stages_dirty[stage_idx] = true;
                        }
                    }
                    if dev.emitted_srvs[stage_idx].contains(&srv_h) {
                        srv_stages_dirty[stage_idx] = true;
                    }
                }
            }
            for (stage_idx, &stage) in ALL_STAGES.iter().enumerate() {
                if srv_stages_dirty[stage_idx] {
                    dev.emit_sampler_views_if_changed(stage_idx, stage);
                }
            }
            // Unbind any active RTVs or DSV referencing the destroyed resource on the host BEFORE
            // flushing and destroying/detaching the host resource.
            let mut fb_scrubbed = false;
            for slot in &mut dev.active_rtv_handles {
                if *slot != 0
                    && dev.rtv_metas.get(slot).map_or(false, |m| m.res_ptr == ptr)
                {
                    *slot = 0;
                    fb_scrubbed = true;
                }
            }
            while dev.active_rtv_handles.last() == Some(&0) {
                dev.active_rtv_handles.pop();
            }
            if dev.active_dsv_handle != 0
                && dev
                    .dsv_metas
                    .get(&dev.active_dsv_handle)
                    .map_or(false, |m| m.res_ptr == ptr)
            {
                dev.active_dsv_handle = 0;
                fb_scrubbed = true;
            }
            dev.rtv_resources.retain(|_, &mut p| p != ptr);
            dev.rtv_metas.retain(|_, m| m.res_ptr != ptr);
            dev.dsv_metas.retain(|_, m| m.res_ptr != ptr);
            dev.srv_metas.retain(|_, m| m.res_ptr != ptr);
            if fb_scrubbed {
                let mut ptr_count = 0usize;
                for &h in &dev.active_rtv_handles {
                    if let Some(&p) = dev.rtv_resources.get(&h) {
                        dev.active_rtv_ptrs[ptr_count] = p;
                        ptr_count += 1;
                    }
                }
                dev.active_rtv_ptr_count = ptr_count;
                dev.active_rtvs_dirty_marked = false;
                let active_rtvs = dev.active_rtv_handles.clone();
                let active_dsv = dev.active_dsv_handle;
                dev.encoder.set_framebuffer_state(active_dsv, &active_rtvs);
                dev.fb_state_bound = true;
            } else {
                for slot in &mut dev.active_rtv_ptrs[..dev.active_rtv_ptr_count] {
                    if *slot == ptr {
                        *slot = core::ptr::null_mut();
                        dev.fb_state_bound = false;
                        dev.active_rtvs_dirty_marked = false;
                    }
                }
            }
            if res.host_res_id != 0 {
                dev.uav_metas.retain(|_, m| m.host_res_id != res.host_res_id && m.res_ptr != ptr);
                for (stage_idx, &stage) in ALL_STAGES.iter().enumerate() {
                    let mut buf_hit = false;
                    for slot in &mut dev.bound_uav_bufs[stage_idx] {
                        if *slot == res.host_res_id {
                            *slot = 0;
                            buf_hit = true;
                        }
                    }
                    if buf_hit {
                        let empty = [VirglShaderBuffer::default(); 16];
                        dev.encoder.set_shader_buffers(stage, 0, &empty);
                    }
                    let mut img_hit = false;
                    for slot in &mut dev.bound_uav_imgs[stage_idx] {
                        if *slot == res.host_res_id {
                            *slot = 0;
                            img_hit = true;
                        }
                    }
                    if img_hit {
                        let empty = [VirglShaderImage {
                            format: PipeFormat::None,
                            access: 0,
                            layer_offset: 0,
                            level_size: 0,
                            res_handle: 0,
                        }; 16];
                        dev.encoder.set_shader_images(stage, 0, &empty);
                    }
                }
                // Scrub destroyed buffer handle from cached IA and UBO bindings AND emit host
                // unbinds before destroying `res.host_res_id` so virglrenderer never logs
                // `vrend_set_single_vbo: Illegal resource` or `vrend_set_uniform_buffer`.
                let mut vbs_scrubbed = false;
                for vb in &mut dev.bound_vbs {
                    if vb.res_handle == res.host_res_id {
                        vb.res_handle = 0;
                        vb.stride = 0;
                        vb.offset = 0;
                        vbs_scrubbed = true;
                    }
                }
                while dev.bound_vb_count > 0 && dev.bound_vbs[dev.bound_vb_count - 1].res_handle == 0 {
                    dev.bound_vb_count -= 1;
                }
                let mut emitted_vbs_scrubbed = false;
                for vb in &mut dev.emitted_vbs {
                    if vb.res_handle == res.host_res_id {
                        vb.res_handle = 0;
                        vb.stride = 0;
                        vb.offset = 0;
                        emitted_vbs_scrubbed = true;
                    }
                }
                while dev.emitted_vb_count > 0
                    && dev.emitted_vbs[dev.emitted_vb_count - 1].res_handle == 0
                {
                    dev.emitted_vb_count -= 1;
                }
                if emitted_vbs_scrubbed {
                    dev.encoder
                        .set_vertex_buffers(&dev.emitted_vbs[..dev.emitted_vb_count]);
                }
                if vbs_scrubbed || emitted_vbs_scrubbed {
                    dev.vbs_dirty = true;
                }
                if dev.bound_ib_res == res.host_res_id {
                    dev.bound_ib_res = 0;
                    dev.bound_ib_base_offset = 0;
                    dev.bound_ib_effective_offset = 0;
                    dev.ib_bound_once = false;
                    dev.encoder.set_index_buffer(0, dev.current_index_size, 0);
                }
                for (stage_idx, stage_ubs) in dev.bound_ubs.iter_mut().enumerate() {
                    let stage = ALL_STAGES[stage_idx];
                    for (ubo_idx, slot) in stage_ubs.iter_mut().enumerate() {
                        if slot.0 == res.host_res_id {
                            *slot = (0, 0, 0);
                            dev.encoder.set_uniform_buffer(stage, ubo_idx as u32, 0, 0, 0);
                        }
                    }
                }
                let _ = dev.flush();
                for alias in &res.tbo_alias_res {
                    if alias.host_res_id != 0 {
                        let _ = escape_destroy_resource(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            alias.host_res_id,
                        );
                    }
                }
                if res.kmd_owns_host_res {
                    // Leave host resource alive for any other process holding the shared handle;
                    // `dxgkrnl` will invoke `DxgkDdiDestroyAllocation` once the last reference closes.
                    if dev.ctx_id != 0 {
                        let _ = escape_detach_resource(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            res.host_res_id,
                        );
                    }
                } else {
                    let _ =
                        escape_destroy_resource(dev.transport.as_mut(), dev.ctx_id, res.host_res_id);
                }
            }
            if res.km_alloc_handle != 0
                && !dev.kt_callbacks.is_null()
                && !dev.h_rt_device.is_null()
            {
                let kt = &*dev.kt_callbacks;
                if res.is_resident {
                    if let Some(evict_cb) = kt.pfnEvictCb {
                        let handles = [res.km_alloc_handle];
                        let mut ev = D3DDDICB_EVICT {
                            NumAllocations: 1,
                            AllocationList: handles.as_ptr(),
                            Flags: 0,
                            NumBytesToTrim: 0,
                        };
                        let _ = evict_cb(dev.h_rt_device, &mut ev);
                    }
                }
                if res.gpu_va != 0 {
                    if let Some(free_va) = kt.pfnFreeGpuVirtualAddressCb {
                        let req = D3DDDICB_FREEGPUVIRTUALADDRESS {
                            BaseAddress: res.gpu_va,
                            Size: res.gpu_va_size,
                        };
                        let _ = free_va(dev.h_rt_device, &req);
                    }
                }
                let handle_list = [res.km_alloc_handle];
                if dev.interface_version >= D3DWDDM2_0_DDI_INTERFACE_VERSION {
                    if let Some(dealloc2_fn) = kt.pfnDeallocate2Cb {
                        let dealloc2 = if !res.h_rt_res.is_null() {
                            D3DDDICB_DEALLOCATE2 {
                                hResource: res.h_rt_res,
                                NumAllocations: 0,
                                HandleList: core::ptr::null(),
                                Flags: 0,
                            }
                        } else {
                            D3DDDICB_DEALLOCATE2 {
                                hResource: core::ptr::null_mut(),
                                NumAllocations: 1,
                                HandleList: handle_list.as_ptr(),
                                Flags: 0,
                            }
                        };
                        let _ = dealloc2_fn(dev.h_rt_device, &dealloc2);
                    } else if let Some(dealloc_cb_fn) = kt.pfnDeallocateCb {
                        let dealloc = if !res.h_rt_res.is_null() {
                            D3DDDICB_DEALLOCATE {
                                hResource: res.h_rt_res,
                                NumAllocations: 0,
                                HandleList: core::ptr::null(),
                            }
                        } else {
                            D3DDDICB_DEALLOCATE {
                                hResource: core::ptr::null_mut(),
                                NumAllocations: 1,
                                HandleList: handle_list.as_ptr(),
                            }
                        };
                        let _ = dealloc_cb_fn(dev.h_rt_device, &dealloc);
                    }
                } else if let Some(dealloc_cb_fn) = kt.pfnDeallocateCb {
                    let dealloc = if !res.h_rt_res.is_null() {
                        D3DDDICB_DEALLOCATE {
                            hResource: res.h_rt_res,
                            NumAllocations: 0,
                            HandleList: core::ptr::null(),
                        }
                    } else {
                        D3DDDICB_DEALLOCATE {
                            hResource: core::ptr::null_mut(),
                            NumAllocations: 1,
                            HandleList: handle_list.as_ptr(),
                        }
                    };
                    let _ = dealloc_cb_fn(dev.h_rt_device, &dealloc);
                }
            }
        }
    }
}

unsafe extern "system" fn umd_resource_map(
    h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
    subresource: UINT,
    map_type: UINT,
    map_flags: UINT,
    mapped: *mut D3D10DDI_MAPPED_SUBRESOURCE,
) {
    if mapped.is_null() {
        return;
    }
    let Some(res) = get_res(h_res) else {
        (*mapped).pData = core::ptr::null_mut();
        (*mapped).RowPitch = 0;
        (*mapped).DepthPitch = 0;
        return;
    };

    let wants_read = map_type == D3D10_DDI_MAP_READ || map_type == D3D10_DDI_MAP_READWRITE;
    let wants_write = map_type != D3D10_DDI_MAP_READ;

    // Respect `D3D10_DDI_MAP_FLAG_DONOTWAIT` on CPU-readback `Map` calls so polling loops
    // (`dwm.exe` / `RdpIdd.dll` / capture apps) never stall synchronously while GPU work is pending.
    if wants_read && (map_flags & D3D10_DDI_MAP_FLAG_DONOTWAIT) != 0 && res.host_res_id != 0 {
        if let Some(dev) = get_dev(h_dev) {
            let needs_sync = res.is_opened
                || res.is_shared
                || !res.has_downloaded_once
                || res.dirty_read_full
                || res.dirty_read_box.is_some();
            if needs_sync && dev.ctx_id != 0 {
                if !dev.encoder.is_empty() {
                    let _ = dev.flush();
                }
                let busy = dev.last_submitted_fence != 0
                    && matches!(
                        escape_poll_fence(dev.transport.as_mut(), dev.last_submitted_fence),
                        Ok((false, _))
                    );
                if busy {
                    (*mapped).pData = core::ptr::null_mut();
                    (*mapped).RowPitch = 0;
                    (*mapped).DepthPitch = 0;
                    dev.set_error(DXGI_DDI_ERR_WASSTILLDRAWING);
                    return;
                }
            }
        }
    }

    res.mapped_for_write = wants_write;
    res.mapped_subresource = subresource;

    if subresource == 0 || res.target == PipeTextureTarget::Buffer {
        if wants_read && res.host_res_id != 0 {
            let freshly_uninit = res.ensure_shadow_for_full_read();
            if !res.shadow.is_empty() {
                if let Some(dev) = get_dev(h_dev) {
                    download_resource_from_host(dev, res);
                    // Safety net: if the initial download failed, zero freshly allocated uninit memory.
                    if freshly_uninit && !res.has_downloaded_once {
                        res.shadow.fill(0);
                    }
                } else if freshly_uninit {
                    res.shadow.fill(0);
                }
            }
        } else {
            res.ensure_shadow();
        }
        (*mapped).pData = res.shadow.as_mut_ptr() as PVOID;
        (*mapped).RowPitch = res.row_pitch;
        (*mapped).DepthPitch = res.depth_pitch;
        return;
    }

    // Subresource > 0 (mip level or array slice)
    let mip_levels = res.mip_levels.max(1);
    let level = subresource % mip_levels;
    let layer = subresource / mip_levels;
    let mip_w = (res.width >> level).max(1);
    let mip_h = if res.target == PipeTextureTarget::Texture1d
        || res.target == PipeTextureTarget::Texture1dArray
    {
        1
    } else {
        (res.height >> level).max(1)
    };
    let layout = dxgi_format_surface_layout(res.raw_dxgi_format, mip_w, mip_h);
    let rp = layout.row_pitch.max(1);
    let rows = if res.target == PipeTextureTarget::Texture1d
        || res.target == PipeTextureTarget::Texture1dArray
    {
        1
    } else {
        layout.num_rows.max(1)
    };
    let dp = rp.saturating_mul(rows);
    let total = (dp as usize).clamp(16, 64 * 1024 * 1024);
    res.subres_shadow.resize(total, 0);
    res.subres_row_pitch = rp;
    res.subres_depth_pitch = dp;
    res.subres_mip_w = mip_w;
    res.subres_mip_h = mip_h;

    if wants_read && res.host_res_id != 0 {
        if let Some(dev) = get_dev(h_dev) {
            // `controlq` is strictly FIFO: flushing pending `SUBMIT_3D` commands before
            // `TransferFromHost3d` guarantees ordering without a redundant `WaitFence` round-trip.
            let _ = dev.flush();
            let copy_len = (dp as usize).min(res.subres_shadow.len());
            if res.is_emulated_a8() {
                let _ = download_rgba8_rect_to_a8_cpu(
                    dev,
                    res.host_res_id,
                    level,
                    layer,
                    0,
                    0,
                    mip_w,
                    mip_h,
                    res.subres_shadow.as_mut_ptr(),
                    rp as usize,
                    0,
                    0,
                    copy_len,
                );
            } else if copy_len <= MAX_ESCAPE_TRANSFER_BYTES {
                let box3d = VirtioGpuBox {
                    x: 0,
                    y: 0,
                    z: layer,
                    w: mip_w,
                    h: mip_h,
                    d: 1,
                };
                let _ = escape_transfer_from_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    res.host_res_id,
                    box3d,
                    0,
                    level,
                    rp,
                    dp,
                    &mut res.subres_shadow[..copy_len],
                );
            }
        }
    }

    (*mapped).pData = res.subres_shadow.as_mut_ptr() as PVOID;
    (*mapped).RowPitch = rp;
    (*mapped).DepthPitch = dp;
}

unsafe extern "system" fn umd_resource_unmap(
    h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
    subresource: UINT,
) {
    let Some(res) = get_res(h_res) else {
        return;
    };
    let sub = if subresource != 0 {
        subresource
    } else {
        res.mapped_subresource
    };
    if res.mapped_for_write {
        res.mapped_for_write = false;
        if let Some(dev) = get_dev(h_dev) {
            if sub == 0 || res.target == PipeTextureTarget::Buffer {
                upload_resource_to_host(dev, res);
            } else if res.host_res_id != 0 && !res.subres_shadow.is_empty() {
                let mip_levels = res.mip_levels.max(1);
                let level = sub % mip_levels;
                let layer = sub / mip_levels;
                let rp = res.subres_row_pitch.max(1) as usize;
                if res.is_emulated_r1() {
                    upload_r1_rect_to_r8_host(
                        dev,
                        res.host_res_id,
                        level,
                        layer,
                        0,
                        0,
                        res.subres_mip_w.max(1),
                        res.subres_mip_h.max(1),
                        res.subres_shadow.as_ptr(),
                        rp,
                    );
                } else if res.is_emulated_a8() {
                    upload_a8_rect_to_rgba8_host(
                        dev,
                        res.host_res_id,
                        level,
                        layer,
                        0,
                        0,
                        res.subres_mip_w.max(1),
                        res.subres_mip_h.max(1),
                        res.subres_shadow.as_ptr(),
                        rp,
                    );
                } else {
                    let _ = dev.flush();
                    let dp = (res.subres_depth_pitch as usize).min(res.subres_shadow.len());
                    let layout = dxgi_format_surface_layout(
                        res.raw_dxgi_format,
                        res.subres_mip_w.max(1),
                        res.subres_mip_h.max(1),
                    );
                    let bh = layout.block_height.max(1);
                    let num_rows = (dp / rp).max(1);
                    let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / rp).max(1);
                    let mut row = 0usize;
                    while row < num_rows {
                        let chunk_rows = rows_per_chunk.min(num_rows - row);
                        let byte_off = row.saturating_mul(rp);
                        let byte_len = chunk_rows
                            .saturating_mul(rp)
                            .min(dp.saturating_sub(byte_off));
                        if byte_len == 0 {
                            break;
                        }
                        let tex_y = (row as u32).saturating_mul(bh);
                        let tex_h = ((chunk_rows as u32).saturating_mul(bh))
                            .min(res.subres_mip_h.saturating_sub(tex_y).max(1))
                            .max(1);
                        let box3d = VirtioGpuBox {
                            x: 0,
                            y: tex_y.min(res.subres_mip_h.saturating_sub(1)),
                            z: layer,
                            w: res.subres_mip_w.max(1),
                            h: tex_h,
                            d: 1,
                        };
                        if let Ok(fence) = escape_transfer_to_host_3d(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            res.host_res_id,
                            box3d,
                            0,
                            level,
                            rp as u32,
                            byte_len as u32,
                            &res.subres_shadow[byte_off..byte_off + byte_len],
                        ) {
                            if fence != 0 && row + chunk_rows < num_rows {
                                let _ = escape_wait_fence(dev.transport.as_mut(), fence, 2000);
                            }
                        }
                        row += chunk_rows;
                    }
                }
            }
            if res.target != PipeTextureTarget::Buffer {
                mark_resource_dirty_for_aperture(dev, res as *mut UmdResource);
            }
        }
    }
    // Release temporary mip/slice shadow buffer on Unmap so large textures never retain
    // dead up-to-64-MiB `subres_shadow` buffers for their entire lifetime.
    if sub != 0 && res.target != PipeTextureTarget::Buffer && !res.subres_shadow.is_empty() {
        res.subres_shadow = Vec::new();
    }
}

unsafe extern "system" fn umd_resource_is_staging_busy(
    h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
) -> BOOL {
    let (Some(dev), Some(res)) = (get_dev(h_dev), get_res(h_res)) else {
        return 0;
    };
    if dev.ctx_id == 0 || res.host_res_id == 0 {
        return 0;
    }
    if !(res.is_opened || res.is_shared || res.dirty_read_full || res.dirty_read_box.is_some()) {
        return 0;
    }
    if !dev.encoder.is_empty() {
        return 1;
    }
    if dev.last_submitted_fence != 0
        && matches!(
            escape_poll_fence(dev.transport.as_mut(), dev.last_submitted_fence),
            Ok((false, _))
        )
    {
        return 1;
    }
    0
}

unsafe extern "system" fn umd_resource_update_subresource_up(
    h_dev: D3D10DDI_HDEVICE,
    h_dst_res: D3D10DDI_HRESOURCE,
    dst_subresource: UINT,
    dst_box: *const D3D10_DDI_BOX,
    src_data: PVOID,
    src_row_pitch: UINT,
    _src_depth_pitch: UINT,
) {
    if src_data.is_null() {
        return;
    }
    let Some(res) = get_res(h_dst_res) else {
        return;
    };
    let mip_levels = res.mip_levels.max(1);
    let level = dst_subresource % mip_levels;
    let layer = dst_subresource / mip_levels;
    let src_ptr = src_data as *const u8;

    if res.target == PipeTextureTarget::Buffer {
        let keep_shadow = res.is_cpu_mappable || !res.shadow.is_empty() || res.host_res_id == 0;
        let buf_limit = res.width as usize;
        let (start, len) = if !dst_box.is_null() {
            let b = &*dst_box;
            if b.right <= 0 || b.right <= b.left {
                (0, 0)
            } else {
                let s = (b.left.max(0) as usize).min(buf_limit);
                let e = (b.right as usize).min(buf_limit);
                (s, e.saturating_sub(s))
            }
        } else {
            (0, buf_limit)
        };
        if len > 0 {
            if keep_shadow {
                res.ensure_shadow();
                let copy_len = len.min(res.shadow.len().saturating_sub(start));
                if copy_len > 0 {
                    core::ptr::copy_nonoverlapping(
                        src_ptr,
                        res.shadow.as_mut_ptr().add(start),
                        copy_len,
                    );
                }
            } else {
                res.mark_dirty_read_full();
            }
            if let Some(dev) = get_dev(h_dev) {
                if res.host_res_id != 0 {
                    let src_slice = core::slice::from_raw_parts(src_ptr, len);
                    upload_buffer_synchronized(dev, res.host_res_id, start, src_slice);
                    mirror_buffer_tbo_aliases(dev, res, start as u32, len as u32);
                    if !res.uploaded_snapshot.is_empty() {
                        if start.saturating_add(len) <= res.uploaded_snapshot.len() {
                            res.uploaded_snapshot[start..start + len].copy_from_slice(src_slice);
                        } else {
                            res.uploaded_snapshot.clear();
                        }
                    }
                }
            }
        }
        return;
    }

    let mip_w = (res.width >> level).max(1);
    let mip_h = if res.target == PipeTextureTarget::Texture1d
        || res.target == PipeTextureTarget::Texture1dArray
    {
        1u32
    } else {
        (res.height >> level).max(1)
    };
    let layout = dxgi_format_surface_layout(res.raw_dxgi_format, mip_w, mip_h);
    let bw = layout.block_width.max(1) as usize;
    let bh = layout.block_height.max(1) as usize;
    let block_bytes = layout.block_bytes.max(1) as usize;

    let (x0, x1, y0, y1) = if !dst_box.is_null() {
        let b = &*dst_box;
        if b.right <= 0 || b.right <= b.left {
            return;
        }
        let x0 = (b.left.max(0) as usize).min(mip_w as usize);
        let x1 = (b.right as usize).min(mip_w as usize);
        let (y0, y1) = if res.target == PipeTextureTarget::Texture1d
            || res.target == PipeTextureTarget::Texture1dArray
        {
            (0usize, 1usize)
        } else {
            if b.bottom <= 0 || b.bottom <= b.top {
                return;
            }
            (
                (b.top.max(0) as usize).min(mip_h as usize),
                (b.bottom as usize).min(mip_h as usize),
            )
        };
        (x0, x1, y0, y1)
    } else {
        (0usize, mip_w as usize, 0usize, mip_h as usize)
    };

    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let bx0 = x0 / bw;
    let bx1 = x1.div_ceil(bw);
    let by0 = y0 / bh;
    let by1 = y1.div_ceil(bh);
    let copy_bytes = bx1.saturating_sub(bx0).saturating_mul(block_bytes);
    let copy_rows = by1.saturating_sub(by0);
    if copy_bytes == 0 || copy_rows == 0 {
        return;
    }
    let src_p = if src_row_pitch > 0 {
        src_row_pitch as usize
    } else {
        copy_bytes
    };
    let safe_row_bytes = copy_bytes.min(src_p);

    if dst_subresource == 0 {
        let keep_shadow = res.is_cpu_mappable || !res.shadow.is_empty() || res.host_res_id == 0;
        if keep_shadow {
            res.ensure_shadow();
            let row_p = res.row_pitch as usize;
            let bx_bytes = bx0.saturating_mul(block_bytes);
            let total_rows = res.num_rows.max(1) as usize;
            let shadow_row_bytes = safe_row_bytes.min(row_p.saturating_sub(bx_bytes));
            let shadow_rows = copy_rows.min(total_rows.saturating_sub(by0));
            for y in 0..shadow_rows {
                let dst_off = (by0 + y).saturating_mul(row_p).saturating_add(bx_bytes);
                let src_off = y.saturating_mul(src_p);
                if shadow_row_bytes > 0 && dst_off + shadow_row_bytes <= res.shadow.len() {
                    core::ptr::copy_nonoverlapping(
                        src_ptr.add(src_off),
                        res.shadow.as_mut_ptr().add(dst_off),
                        shadow_row_bytes,
                    );
                }
            }
        } else {
            res.mark_dirty_read_rect(
                x0 as u32,
                y0 as u32,
                (x1 - x0) as u32,
                (y1 - y0) as u32,
            );
        }
    }

    if let Some(dev) = get_dev(h_dev) {
        if res.host_res_id != 0 {
            if dst_subresource == 0
                && res.target == PipeTextureTarget::Texture2d
                && !res.pipe_format.is_block_compressed()
                && res.depth <= 1
            {
                res.mark_dirty_aperture_rect(
                    x0 as u32,
                    y0 as u32,
                    (x1 - x0) as u32,
                    (y1 - y0) as u32,
                );
                if res.km_alloc_handle != 0
                    && !res.is_scanout_primary
                    && !res.is_opened
                    && res.needs_aperture_sync
                    && !res.is_dedicated_vram
                    && !dev.dirty_aperture_resources.contains(&(res as *mut UmdResource))
                {
                    dev.dirty_aperture_resources.push(res as *mut UmdResource);
                }
            } else {
                mark_resource_dirty_for_aperture(dev, res as *mut UmdResource);
            }
            if res.is_emulated_r1() {
                upload_r1_rect_to_r8_host(
                    dev,
                    res.host_res_id,
                    level,
                    layer,
                    x0 as u32,
                    y0 as u32,
                    (x1 - x0) as u32,
                    (y1 - y0) as u32,
                    src_ptr,
                    src_p,
                );
                return;
            }
            if res.is_emulated_a8() {
                upload_a8_rect_to_rgba8_host(
                    dev,
                    res.host_res_id,
                    level,
                    layer,
                    x0 as u32,
                    y0 as u32,
                    (x1 - x0) as u32,
                    (y1 - y0) as u32,
                    src_ptr,
                    src_p,
                );
                return;
            }
            let host_min_stride = if res.pipe_format.is_block_compressed() {
                ((x1 - x0) as u32)
                    .div_ceil(4)
                    .max(1)
                    .saturating_mul(res.pipe_format.bytes_per_pixel().max(1)) as usize
            } else {
                (x1 - x0).saturating_mul(res.pipe_format.bytes_per_pixel().max(1) as usize)
            };
            if copy_bytes < host_min_stride {
                return;
            }
            let total_packed_bytes = copy_rows.saturating_mul(copy_bytes);
            let tightly_packed = src_p == copy_bytes && safe_row_bytes == copy_bytes;
            if total_packed_bytes <= 40 * 1024 && !res.pipe_format.is_block_compressed() {
                // Fast in-stream inline texture upload (e.g. DirectWrite glyph atlas & DWM dirty
                // tiles <= 40 KiB): preserves strict FIFO order with buffered Draws with ZERO
                // `flush()`, ZERO `DxgkDdiEscape(TransferToHost3d)`, and ZERO fence wait!
                let tex_y = (by0 * bh) as u32;
                let tex_h = (y1 - y0).max(1) as u32;
                if tightly_packed {
                    let direct_slice = core::slice::from_raw_parts(src_ptr, total_packed_bytes);
                    dev.encoder.resource_inline_write(
                        res.host_res_id,
                        level,
                        0,
                        copy_bytes as u32,
                        total_packed_bytes as u32,
                        x0 as u32,
                        tex_y.min(mip_h.saturating_sub(1)),
                        layer,
                        (x1 - x0) as u32,
                        tex_h,
                        1,
                        direct_slice,
                    );
                } else {
                    let mut packed = core::mem::take(&mut dev.pack_scratch);
                    packed.clear();
                    if packed.capacity() < total_packed_bytes {
                        packed.reserve(total_packed_bytes);
                    }
                    packed.set_len(total_packed_bytes);
                    for r in 0..copy_rows {
                        let s_off = r.saturating_mul(src_p);
                        let d_off = r.saturating_mul(copy_bytes);
                        core::ptr::copy_nonoverlapping(
                            src_ptr.add(s_off),
                            packed.as_mut_ptr().add(d_off),
                            safe_row_bytes,
                        );
                        if safe_row_bytes < copy_bytes {
                            core::ptr::write_bytes(
                                packed.as_mut_ptr().add(d_off + safe_row_bytes),
                                0,
                                copy_bytes - safe_row_bytes,
                            );
                        }
                    }
                    dev.encoder.resource_inline_write(
                        res.host_res_id,
                        level,
                        0,
                        copy_bytes as u32,
                        total_packed_bytes as u32,
                        x0 as u32,
                        tex_y.min(mip_h.saturating_sub(1)),
                        layer,
                        (x1 - x0) as u32,
                        tex_h,
                        1,
                        &packed[..total_packed_bytes],
                    );
                    dev.pack_scratch = packed;
                    dev.trim_pack_scratch();
                }
                dev.maybe_auto_flush();
                return;
            }
            let _ = dev.flush();
            let rows_per_chunk = (MAX_ESCAPE_TRANSFER_BYTES / copy_bytes).max(1);
            let mut row = 0usize;
            while row < copy_rows {
                let chunk_rows = rows_per_chunk.min(copy_rows - row);
                let chunk_bytes = chunk_rows.saturating_mul(copy_bytes);
                let tex_y = ((by0 + row) * bh) as u32;
                let max_h = (y1 as u32).saturating_sub(tex_y).max(1);
                let tex_h = ((chunk_rows * bh) as u32).min(max_h).max(1);
                let box3d = VirtioGpuBox {
                    x: x0 as u32,
                    y: tex_y.min(mip_h.saturating_sub(1)),
                    z: layer,
                    w: (x1 - x0) as u32,
                    h: tex_h,
                    d: 1,
                };
                let transfer_res = if tightly_packed {
                    let src_slice = core::slice::from_raw_parts(
                        src_ptr.add(row.saturating_mul(src_p)),
                        chunk_bytes,
                    );
                    escape_transfer_to_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        res.host_res_id,
                        box3d,
                        0,
                        level,
                        copy_bytes as u32,
                        chunk_bytes as u32,
                        src_slice,
                    )
                } else {
                    let mut packed = core::mem::take(&mut dev.pack_scratch);
                    packed.clear();
                    if packed.capacity() < chunk_bytes {
                        packed.reserve(chunk_bytes);
                    }
                    packed.set_len(chunk_bytes);
                    for r in 0..chunk_rows {
                        let s_off = (row + r).saturating_mul(src_p);
                        let d_off = r.saturating_mul(copy_bytes);
                        core::ptr::copy_nonoverlapping(
                            src_ptr.add(s_off),
                            packed.as_mut_ptr().add(d_off),
                            safe_row_bytes,
                        );
                        if safe_row_bytes < copy_bytes {
                            core::ptr::write_bytes(
                                packed.as_mut_ptr().add(d_off + safe_row_bytes),
                                0,
                                copy_bytes - safe_row_bytes,
                            );
                        }
                    }
                    let res_tr = escape_transfer_to_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        res.host_res_id,
                        box3d,
                        0,
                        level,
                        copy_bytes as u32,
                        chunk_bytes as u32,
                        &packed[..chunk_bytes],
                    );
                    dev.pack_scratch = packed;
                    dev.trim_pack_scratch();
                    res_tr
                };
                if let Ok(fence) = transfer_res {
                    if fence != 0 && row + chunk_rows < copy_rows {
                        let _ = escape_wait_fence(dev.transport.as_mut(), fence, 2000);
                    }
                }
                row += chunk_rows;
            }
        }
    }
}

unsafe extern "system" fn umd_resource_copy(
    h_dev: D3D10DDI_HDEVICE,
    h_dst: D3D10DDI_HRESOURCE,
    h_src: D3D10DDI_HRESOURCE,
) {
    let (Some(dev), Some(dst), Some(src)) = (get_dev(h_dev), get_res(h_dst), get_res(h_src)) else {
        return;
    };
    if dst.host_res_id != 0 && src.host_res_id != 0 {
        let levels = dst.mip_levels.min(src.mip_levels).max(1);
        let layers = dst.array_size.min(src.array_size).max(1);
        let need_blit = dst.pipe_format != src.pipe_format
            && dst.target != PipeTextureTarget::Buffer
            && src.target != PipeTextureTarget::Buffer;
        for level in 0..levels {
            let w = (dst.width.min(src.width) >> level).max(1);
            let h = if dst.target == PipeTextureTarget::Buffer
                || dst.target == PipeTextureTarget::Texture1d
            {
                1
            } else {
                (dst.height.min(src.height) >> level).max(1)
            };
            let d = if dst.target == PipeTextureTarget::Texture3d {
                (dst.depth.min(src.depth) >> level).max(1)
            } else {
                layers
            };
            if need_blit {
                dev.encoder.blit(&VirglBlitInfo {
                    mask: 0x0F, // PIPE_MASK_RGBA
                    filter: PipeTexFilter::Nearest,
                    scissor_enable: false,
                    alpha_blend: false,
                    scissor: VirglScissor {
                        minx: 0,
                        miny: 0,
                        maxx: 0,
                        maxy: 0,
                    },
                    dst_res_handle: dst.host_res_id,
                    dst_level: level,
                    dst_format: dst.pipe_format,
                    dst_x: 0,
                    dst_y: 0,
                    dst_z: 0,
                    dst_w: w,
                    dst_h: h,
                    dst_d: d,
                    src_res_handle: src.host_res_id,
                    src_level: level,
                    src_format: src.pipe_format,
                    src_x: 0,
                    src_y: 0,
                    src_z: 0,
                    src_w: w,
                    src_h: h,
                    src_d: d,
                });
            } else {
                dev.encoder.resource_copy_region(
                    dst.host_res_id,
                    level,
                    0,
                    0,
                    0,
                    src.host_res_id,
                    level,
                    0,
                    0,
                    0,
                    w,
                    h,
                    d,
                );
                if dst.target == PipeTextureTarget::Buffer {
                    mirror_buffer_tbo_aliases(dev, dst, 0, w);
                    dst.uploaded_snapshot.clear();
                }
            }
        }
    }
    // In offline mode (`host_res_id == 0`), mirror shadow bytes on CPU; for live GPU resources,
    // `resource_copy_region` / `blit` executes on host GPU and `mark_resource_dirty_for_aperture`
    // marks `dst` dirty for readback, avoiding a wasted multi-megabyte CPU memcpy.
    if dst.host_res_id == 0 || src.host_res_id == 0 {
        let copy_len = dst.shadow.len().min(src.shadow.len());
        if copy_len > 0 {
            dst.shadow[..copy_len].copy_from_slice(&src.shadow[..copy_len]);
        }
    }
    mark_resource_dirty_for_aperture(dev, dst as *mut UmdResource);
    dev.report_diag(viogpu_abi::umd_diag_flags::COPY_CALLED, 0, 0);
}

unsafe extern "system" fn umd_resource_resolve_subresource(
    h_dev: D3D10DDI_HDEVICE,
    h_dst: D3D10DDI_HRESOURCE,
    dst_subres: UINT,
    h_src: D3D10DDI_HRESOURCE,
    src_subres: UINT,
    resolve_format: UINT,
) {
    let (Some(dev), Some(dst), Some(src)) = (get_dev(h_dev), get_res(h_dst), get_res(h_src)) else {
        return;
    };
    if dst.host_res_id == 0 || src.host_res_id == 0 {
        return;
    }
    let dst_level = dst_subres % dst.mip_levels.max(1);
    let dst_layer = dst_subres / dst.mip_levels.max(1);
    let src_level = src_subres % src.mip_levels.max(1);
    let src_layer = src_subres / src.mip_levels.max(1);
    let w = (dst.width.min(src.width) >> dst_level).max(1);
    let h = (dst.height.min(src.height) >> dst_level).max(1);
    let fmt = match DxgiFormat::from_u32(resolve_format).to_pipe_format() {
        PipeFormat::None => dst.pipe_format,
        f => f,
    };
    let mask = match fmt {
        PipeFormat::Z16Unorm | PipeFormat::Z32Float => 0x10, // PIPE_MASK_Z
        PipeFormat::S8UintZ24Unorm
        | PipeFormat::Z24UnormS8Uint
        | PipeFormat::Z32FloatS8X24Uint => 0x30, // PIPE_MASK_ZS
        _ => 0x0F, // PIPE_MASK_RGBA
    };
    dev.encoder.blit(&VirglBlitInfo {
        mask,
        filter: PipeTexFilter::Nearest,
        scissor_enable: false,
        alpha_blend: false,
        scissor: VirglScissor {
            minx: 0,
            miny: 0,
            maxx: 0,
            maxy: 0,
        },
        dst_res_handle: dst.host_res_id,
        dst_level,
        dst_format: fmt,
        dst_x: 0,
        dst_y: 0,
        dst_z: dst_layer,
        dst_w: w,
        dst_h: h,
        dst_d: 1,
        src_res_handle: src.host_res_id,
        src_level,
        src_format: fmt,
        src_x: 0,
        src_y: 0,
        src_z: src_layer,
        src_w: w,
        src_h: h,
        src_d: 1,
    });
    mark_resource_dirty_for_aperture(dev, dst as *mut UmdResource);
    dev.report_diag(viogpu_abi::umd_diag_flags::COPY_CALLED, 0, 0);
}

unsafe extern "system" fn umd_resource_copy_region(
    h_dev: D3D10DDI_HDEVICE,
    h_dst: D3D10DDI_HRESOURCE,
    dst_subres: UINT,
    dst_x: UINT,
    dst_y: UINT,
    dst_z: UINT,
    h_src: D3D10DDI_HRESOURCE,
    src_subres: UINT,
    src_box: *const D3D10_DDI_BOX,
) {
    let (Some(dev), Some(dst), Some(src)) = (get_dev(h_dev), get_res(h_dst), get_res(h_src)) else {
        return;
    };
    let dst_level = dst_subres % dst.mip_levels.max(1);
    let dst_layer = dst_subres / dst.mip_levels.max(1);
    let src_level = src_subres % src.mip_levels.max(1);
    let src_layer = src_subres / src.mip_levels.max(1);
    let src_mip_w = (src.width >> src_level).max(1);
    let src_mip_h = if src.target == PipeTextureTarget::Buffer
        || src.target == PipeTextureTarget::Texture1d
        || src.target == PipeTextureTarget::Texture1dArray
    {
        1
    } else {
        (src.height >> src_level).max(1)
    };
    let src_mip_d = if src.target == PipeTextureTarget::Texture3d {
        (src.depth >> src_level).max(1)
    } else {
        1
    };
    let dst_mip_w = (dst.width >> dst_level).max(1);
    let dst_mip_h = if dst.target == PipeTextureTarget::Buffer
        || dst.target == PipeTextureTarget::Texture1d
        || dst.target == PipeTextureTarget::Texture1dArray
    {
        1
    } else {
        (dst.height >> dst_level).max(1)
    };
    let dst_mip_d = if dst.target == PipeTextureTarget::Texture3d {
        (dst.depth >> dst_level).max(1)
    } else {
        1
    };

    // Per D3D11 `CopySubresourceRegion` spec: an empty `src_box` (`left >= right`, `top >= bottom`,
    // or `front >= back`) is a no-op, and out-of-bounds source/destination coordinates must be
    // clipped rather than forwarded out-of-bounds to `virglrenderer`.
    let (mut dx, mut dy, mut dz, sx, sy, sz, w, h, d) = if !src_box.is_null() {
        let b = &*src_box;
        if b.right <= b.left || b.bottom <= b.top || b.back <= b.front {
            return;
        }
        let mut s_x = b.left;
        let mut s_y = b.top;
        let mut s_z = b.front;
        let mut d_x = dst_x as i64;
        let mut d_y = dst_y as i64;
        let mut d_z = dst_z as i64;
        let s_r = b.right.min(src_mip_w as i32);
        let s_b = b.bottom.min(src_mip_h as i32);
        let s_bk = b.back.min(src_mip_d as i32);
        if s_x < 0 {
            d_x -= s_x as i64;
            s_x = 0;
        }
        if s_y < 0 {
            d_y -= s_y as i64;
            s_y = 0;
        }
        if s_z < 0 {
            d_z -= s_z as i64;
            s_z = 0;
        }
        if s_r <= s_x || s_b <= s_y || s_bk <= s_z {
            return;
        }
        if d_x >= dst_mip_w as i64 || d_y >= dst_mip_h as i64 || d_z >= dst_mip_d as i64 {
            return;
        }
        let mut cw = (s_r - s_x) as i64;
        let mut ch = (s_b - s_y) as i64;
        let mut cd = (s_bk - s_z) as i64;
        if d_x < 0 {
            s_x += (-d_x) as i32;
            cw += d_x;
            d_x = 0;
        }
        if d_y < 0 {
            s_y += (-d_y) as i32;
            ch += d_y;
            d_y = 0;
        }
        if d_z < 0 {
            s_z += (-d_z) as i32;
            cd += d_z;
            d_z = 0;
        }
        cw = cw.min((dst_mip_w as i64) - d_x);
        ch = ch.min((dst_mip_h as i64) - d_y);
        cd = cd.min((dst_mip_d as i64) - d_z);
        if cw <= 0 || ch <= 0 || cd <= 0 {
            return;
        }
        (
            d_x as u32,
            d_y as u32,
            d_z as u32,
            s_x as u32,
            s_y as u32,
            s_z as u32,
            cw as u32,
            ch as u32,
            cd as u32,
        )
    } else {
        if dst_x >= dst_mip_w || dst_y >= dst_mip_h || dst_z >= dst_mip_d {
            return;
        }
        let cw = src_mip_w.min(dst_mip_w - dst_x);
        let ch = src_mip_h.min(dst_mip_h - dst_y);
        let cd = src_mip_d.min(dst_mip_d - dst_z);
        if cw == 0 || ch == 0 || cd == 0 {
            return;
        }
        (dst_x, dst_y, dst_z, 0, 0, 0, cw, ch, cd)
    };
    let _ = (&mut dx, &mut dy, &mut dz);
    let eff_dst_z = if dst.target == PipeTextureTarget::Texture3d {
        dz
    } else {
        dst_layer.saturating_add(dz)
    };
    let eff_src_z = if src.target == PipeTextureTarget::Texture3d {
        sz
    } else {
        src_layer.saturating_add(sz)
    };
    if dst.host_res_id != 0 && src.host_res_id != 0 {
        if dst.pipe_format != src.pipe_format
            && dst.target != PipeTextureTarget::Buffer
            && src.target != PipeTextureTarget::Buffer
        {
            dev.encoder.blit(&VirglBlitInfo {
                mask: 0x0F,
                filter: PipeTexFilter::Nearest,
                scissor_enable: false,
                alpha_blend: false,
                scissor: VirglScissor {
                    minx: 0,
                    miny: 0,
                    maxx: 0,
                    maxy: 0,
                },
                dst_res_handle: dst.host_res_id,
                dst_level,
                dst_format: dst.pipe_format,
                dst_x: dx,
                dst_y: dy,
                dst_z: eff_dst_z,
                dst_w: w,
                dst_h: h,
                dst_d: d,
                src_res_handle: src.host_res_id,
                src_level,
                src_format: src.pipe_format,
                src_x: sx,
                src_y: sy,
                src_z: eff_src_z,
                src_w: w,
                src_h: h,
                src_d: d,
            });
        } else {
            dev.encoder.resource_copy_region(
                dst.host_res_id,
                dst_level,
                dx,
                dy,
                eff_dst_z,
                src.host_res_id,
                src_level,
                sx,
                sy,
                eff_src_z,
                w,
                h,
                d,
            );
            if dst.target == PipeTextureTarget::Buffer {
                mirror_buffer_tbo_aliases(dev, dst, dx, w);
                dst.uploaded_snapshot.clear();
            }
        }
        if dst_subres == 0
            && dst.target == PipeTextureTarget::Texture2d
            && !dst.pipe_format.is_block_compressed()
            && dst.depth <= 1
        {
            dst.mark_dirty_read_rect(dx, dy, w, h);
            dst.mark_dirty_aperture_rect(dx, dy, w, h);
            if dst.host_res_id != 0
                && dst.km_alloc_handle != 0
                && !dst.is_scanout_primary
                && !dst.is_opened
                && dst.needs_aperture_sync
                && !dst.is_dedicated_vram
                && !dev.dirty_aperture_resources.contains(&(dst as *mut UmdResource))
            {
                dev.dirty_aperture_resources.push(dst as *mut UmdResource);
            }
        } else {
            mark_resource_dirty_for_aperture(dev, dst as *mut UmdResource);
        }
        dev.report_diag(viogpu_abi::umd_diag_flags::COPY_REGION_CALLED, 0, 0);
        if dev.diag_log_lines < 24 {
            let line = format!(
                "CPYR c{} d={} s={} {}x{}",
                dev.ctx_id, dst.host_res_id, src.host_res_id, w, h
            );
            dev.log_trace(&line);
        }
        dev.maybe_auto_flush();
    }
}

unsafe extern "system" fn umd_gen_mips(
    h_dev: D3D10DDI_HDEVICE,
    h_srv: D3D10DDI_HSHADERRESOURCEVIEW,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let srv_handle = read_handle_u32(h_srv.pDrvPrivate);
    let Some(&meta) = dev.srv_metas.get(&srv_handle) else {
        return;
    };
    if meta.host_res_id == 0 || meta.mip_levels <= 1 {
        return;
    }
    let layers = meta
        .last_layer
        .saturating_sub(meta.first_layer)
        .saturating_add(1)
        .max(1);
    for level in 1..meta.mip_levels {
        let src_w = (meta.width >> (level - 1)).max(1);
        let src_h = (meta.height >> (level - 1)).max(1);
        let dst_w = (meta.width >> level).max(1);
        let dst_h = (meta.height >> level).max(1);
        dev.encoder.blit(&VirglBlitInfo {
            mask: 0x0F,
            filter: PipeTexFilter::Linear,
            scissor_enable: false,
            alpha_blend: false,
            scissor: VirglScissor {
                minx: 0,
                miny: 0,
                maxx: 0,
                maxy: 0,
            },
            dst_res_handle: meta.host_res_id,
            dst_level: level,
            dst_format: meta.pipe_format,
            dst_x: 0,
            dst_y: 0,
            dst_z: meta.first_layer,
            dst_w,
            dst_h,
            dst_d: layers,
            src_res_handle: meta.host_res_id,
            src_level: level - 1,
            src_format: meta.pipe_format,
            src_x: 0,
            src_y: 0,
            src_z: meta.first_layer,
            src_w,
            src_h,
            src_d: layers,
        });
    }
}

// ---------------------------------------------------------------------------
// Views, Render Targets, Shaders, Input Layouts, States & Capabilities
// ---------------------------------------------------------------------------

unsafe extern "system" fn umd_calc_handle_size(_h_dev: D3D10DDI_HDEVICE, _arg: PVOID) -> SIZE_T {
    size_of::<u64>()
}

fn resolve_view_pipe_format(view_dxgi_fmt: u32, res: &UmdResource) -> (PipeFormat, [u8; 4]) {
    let eff = if view_dxgi_fmt != 0 {
        view_dxgi_fmt
    } else {
        res.raw_dxgi_format
    };
    if res.is_emulated_a8() && eff == DxgiFormat::A8Unorm as u32 {
        // Backed by `GL_RGBA8` for native alpha RTV/blend/clear; SRV swizzle
        // `[PIPE_SWIZZLE_0, PIPE_SWIZZLE_0, PIPE_SWIZZLE_0, PIPE_SWIZZLE_W]` exposes exact `(0, 0, 0, alpha)`.
        return (PipeFormat::R8G8B8A8Unorm, [4, 4, 4, 3]);
    }
    let pipe_fmt = match DxgiFormat::from_u32(eff).to_pipe_format() {
        PipeFormat::None => res.pipe_format,
        f => f,
    };
    let swizzle = match pipe_fmt {
        PipeFormat::B8G8R8X8Unorm | PipeFormat::B8G8R8X8Srgb => [0, 1, 2, 5],
        _ => [0, 1, 2, 3],
    };
    (pipe_fmt, swizzle)
}

unsafe extern "system" fn umd_create_render_target_view(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D10DDIARG_CREATERENDERTARGETVIEW,
    h_rtv: D3D10DDI_HRENDERTARGETVIEW,
    _h_rt_rtv: D3D10DDI_HRTRENDERTARGETVIEW,
) {
    if args.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let desc = &*args;
    if let Some(res) = get_res(desc.hDrvResource) {
        if res.host_res_id != 0 {
            let (fmt, _) = resolve_view_pipe_format(desc.Format, res);
            let handle = dev.alloc_handle();
            let level = desc.Tex2D.MipSlice.min(res.mip_levels.saturating_sub(1));
            let first_layer = desc.Tex2D.FirstArraySlice.min(res.array_size.saturating_sub(1));
            let layer_count = if desc.Tex2D.ArraySize == 0 || desc.Tex2D.ArraySize == u32::MAX {
                1
            } else {
                desc.Tex2D.ArraySize
            };
            let last_layer = first_layer
                .saturating_add(layer_count.saturating_sub(1))
                .min(res.array_size.saturating_sub(1));
            dev.encoder.create_surface(
                handle,
                res.host_res_id,
                fmt,
                level,
                first_layer as u16,
                last_layer as u16,
            );
            dev.surfaces.insert(handle, res.host_res_id);
            dev.rtv_resources.insert(handle, res as *mut UmdResource);
            dev.rtv_metas.insert(
                handle,
                RtvMeta {
                    res_ptr: res as *mut UmdResource,
                    pipe_format: fmt,
                    level,
                    first_layer: first_layer as u16,
                    last_layer: last_layer as u16,
                },
            );
            write_handle_u32(h_rtv.pDrvPrivate, handle);
            return;
        }
    }
    write_handle_u32(h_rtv.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_destroy_render_target_view(
    h_dev: D3D10DDI_HDEVICE,
    h_rtv: D3D10DDI_HRENDERTARGETVIEW,
) {
    let handle = read_handle_u32(h_rtv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            let mut was_active = false;
            for slot in &mut dev.active_rtv_handles {
                if *slot == handle {
                    *slot = 0;
                    was_active = true;
                }
            }
            while dev.active_rtv_handles.last() == Some(&0) {
                dev.active_rtv_handles.pop();
            }
            if was_active {
                let active_rtvs = dev.active_rtv_handles.clone();
                let active_dsv = dev.active_dsv_handle;
                dev.encoder.set_framebuffer_state(active_dsv, &active_rtvs);
            }
            dev.encoder.destroy_object(VirglObjectType::Surface, handle);
            dev.surfaces.remove(&handle);
            dev.rtv_resources.remove(&handle);
            dev.rtv_metas.remove(&handle);
            let mut ptr_count = 0usize;
            for &h in &dev.active_rtv_handles {
                if let Some(&p) = dev.rtv_resources.get(&h) {
                    dev.active_rtv_ptrs[ptr_count] = p;
                    ptr_count += 1;
                }
            }
            dev.active_rtv_ptr_count = ptr_count;
            dev.active_rtvs_dirty_marked = false;
            dev.fb_state_bound = was_active;
        }
        write_handle_u32(h_rtv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_depth_stencil_view(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D11DDIARG_CREATEDEPTHSTENCILVIEW,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
    _h_rt_dsv: D3D10DDI_HRTDEPTHSTENCILVIEW,
) {
    if args.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let desc = &*args;
    if let Some(res) = get_res(desc.hDrvResource) {
        if res.host_res_id != 0 {
            let handle = dev.alloc_handle();
            let (resolved, _) = resolve_view_pipe_format(desc.Format, res);
            let fmt = if resolved == PipeFormat::None {
                PipeFormat::S8UintZ24Unorm
            } else {
                resolved
            };
            let level = desc.Tex2D.MipSlice.min(res.mip_levels.saturating_sub(1));
            let first_layer = desc.Tex2D.FirstArraySlice.min(res.array_size.saturating_sub(1));
            let layer_count = if desc.Tex2D.ArraySize == 0 || desc.Tex2D.ArraySize == u32::MAX {
                1
            } else {
                desc.Tex2D.ArraySize
            };
            let last_layer = first_layer
                .saturating_add(layer_count.saturating_sub(1))
                .min(res.array_size.saturating_sub(1));
            dev.encoder.create_surface(
                handle,
                res.host_res_id,
                fmt,
                level,
                first_layer as u16,
                last_layer as u16,
            );
            dev.dsv_metas.insert(
                handle,
                DsvMeta {
                    res_ptr: res as *mut UmdResource,
                    pipe_format: fmt,
                    level,
                    first_layer: first_layer as u16,
                    last_layer: last_layer as u16,
                },
            );
            write_handle_u32(h_dsv.pDrvPrivate, handle);
            return;
        }
    }
    write_handle_u32(h_dsv.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_destroy_depth_stencil_view(
    h_dev: D3D10DDI_HDEVICE,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
) {
    let handle = read_handle_u32(h_dsv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if dev.active_dsv_handle == handle {
                dev.active_dsv_handle = 0;
                let active_rtvs = dev.active_rtv_handles.clone();
                dev.encoder.set_framebuffer_state(0, &active_rtvs);
                dev.fb_state_bound = true;
            }
            dev.dsv_metas.remove(&handle);
            dev.encoder.destroy_object(VirglObjectType::Surface, handle);
        }
        write_handle_u32(h_dsv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_shader_resource_view(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D11DDIARG_CREATESHADERRESOURCEVIEW,
    h_srv: D3D10DDI_HSHADERRESOURCEVIEW,
    _h_rt_srv: D3D10DDI_HRTSHADERRESOURCEVIEW,
) {
    if args.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let desc = &*args;
    if let Some(res) = get_res(desc.hDrvResource) {
        if res.host_res_id != 0 {
            let handle = dev.alloc_handle();
            let (fmt, swizzle) = resolve_view_pipe_format(desc.Format, res);
            if desc.ResourceDimension == D3D10DDIRESOURCE_BUFFER
                || desc.ResourceDimension == D3D11DDIRESOURCE_BUFFEREX
            {
                // StructuredBuffer (`Format == UNKNOWN`, `byte_stride > 0`) and ByteAddressBuffer
                // (`BUFFEREX` with `D3D11_BUFFEREX_SRV_FLAG_RAW = 1`) are declared as `UINT`
                // `BUFFER` views in TGSI and indexed in 32-bit dwords.
                let is_raw = desc.ResourceDimension == D3D11DDIRESOURCE_BUFFEREX
                    && (desc.Data[2] & 1) != 0;
                let is_structured = desc.Format == 0 && res.byte_stride > 0;
                let (view_fmt, view_swizzle, first_elem, last_elem) = if is_structured {
                    let stride = res.byte_stride.max(4);
                    let max_dwords = (res.width / 4).max(1);
                    let first_byte = desc.Data[0].saturating_mul(stride);
                    let num_bytes = desc.Data[1].max(1).saturating_mul(stride);
                    let fe = (first_byte / 4).min(max_dwords.saturating_sub(1));
                    let le = fe
                        .saturating_add(num_bytes.div_ceil(4).saturating_sub(1))
                        .min(max_dwords.saturating_sub(1));
                    (PipeFormat::R32Uint, [0u8, 1, 2, 3], fe, le)
                } else if is_raw {
                    let max_dwords = (res.width / 4).max(1);
                    let fe = desc.Data[0].min(max_dwords.saturating_sub(1));
                    let num = desc.Data[1].max(1);
                    let le = fe
                        .saturating_add(num.saturating_sub(1))
                        .min(max_dwords.saturating_sub(1));
                    (PipeFormat::R32Uint, [0u8, 1, 2, 3], fe, le)
                } else {
                    let bpe = fmt.bytes_per_pixel().max(1);
                    let max_elems = (res.width / bpe).max(1);
                    let fe = desc.Data[0].min(max_elems.saturating_sub(1));
                    let num = desc.Data[1].max(1);
                    let le = fe
                        .saturating_add(num.saturating_sub(1))
                        .min(max_elems.saturating_sub(1));
                    (fmt, swizzle, fe, le)
                };
                let bpe = view_fmt.bytes_per_pixel().max(1);
                let first_byte = first_elem.saturating_mul(bpe);
                let elem_count = last_elem.saturating_sub(first_elem).saturating_add(1);
                let view_byte_len = elem_count.saturating_mul(bpe).max(1);
                let tbo_key = (view_fmt, first_elem, last_elem);
                // Bind directly to `res.host_res_id` ONLY when `first_elem == 0` (offset 0 is
                // unconditionally aligned on every OpenGL driver) and no conflicting primary view
                // exists. For any non-zero `first_elem` (e.g. `R8_UINT` `FirstElement=1..3` or
                // `R16_SINT` `FirstElement=1`, which violates `GL_TEXTURE_BUFFER_OFFSET_ALIGNMENT`
                // and causes `virglrenderer` to permanently poison `ctx->in_error = true`!) or
                // secondary format on the same buffer, back the view with a range-sliced alias
                // buffer starting at byte offset `0`.
                let mut tbo_alias_res_id = 0u32;
                let (tbo_res_id, host_first_elem, host_last_elem) = if first_elem == 0
                    && (res.primary_tbo_key.is_none() || res.primary_tbo_key == Some(tbo_key))
                {
                    res.primary_tbo_key = Some(tbo_key);
                    (res.host_res_id, 0u32, last_elem)
                } else if let Some(existing) =
                    res.tbo_alias_res.iter_mut().find(|a| a.key == tbo_key)
                {
                    existing.ref_count = existing.ref_count.saturating_add(1);
                    tbo_alias_res_id = existing.host_res_id;
                    let max_alias_last = (existing.byte_len / bpe).saturating_sub(1);
                    (
                        existing.host_res_id,
                        0u32,
                        elem_count.saturating_sub(1).min(max_alias_last),
                    )
                } else {
                    let alias_len = if first_elem == 0 {
                        res.width.max(1)
                    } else {
                        view_byte_len.min(res.width.saturating_sub(first_byte)).max(1)
                    };
                    let max_alias_last = (alias_len / bpe).saturating_sub(1);
                    match escape_create_resource_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        PipeTextureTarget::Buffer as u32,
                        PipeFormat::R8Unorm as u32,
                        PipeBindFlags::SAMPLER_VIEW,
                        alias_len,
                        1,
                        1,
                    ) {
                        Ok(alias_id) if alias_id != 0 => {
                            dev.encoder.resource_copy_region(
                                alias_id,
                                0,
                                0,
                                0,
                                0,
                                res.host_res_id,
                                0,
                                first_byte,
                                0,
                                0,
                                alias_len,
                                1,
                                1,
                            );
                            res.tbo_alias_res.push(TboAlias {
                                key: tbo_key,
                                host_res_id: alias_id,
                                src_byte_offset: first_byte,
                                byte_len: alias_len,
                                ref_count: 1,
                            });
                            tbo_alias_res_id = alias_id;
                            (alias_id, 0u32, elem_count.saturating_sub(1).min(max_alias_last))
                        }
                        _ => {
                            // Never pass an unaligned non-zero `first_elem` to `virglrenderer`,
                            // which would permanently poison `ctx->in_error = true`.
                            if first_elem != 0 {
                                write_handle_u32(h_srv.pDrvPrivate, 0);
                                return;
                            }
                            (res.host_res_id, 0u32, last_elem)
                        }
                    }
                };
                dev.encoder.create_buffer_sampler_view(
                    handle,
                    tbo_res_id,
                    view_fmt,
                    host_first_elem,
                    host_last_elem,
                    view_swizzle,
                );
                dev.srv_metas.insert(
                    handle,
                    SrvMeta {
                        res_ptr: res as *mut UmdResource,
                        host_res_id: tbo_res_id,
                        tbo_alias_res_id,
                        target: PipeTextureTarget::Buffer,
                        pipe_format: view_fmt,
                        width: view_byte_len,
                        height: 1,
                        mip_levels: 1,
                        first_level: 0,
                        last_level: 0,
                        first_layer: 0,
                        last_layer: 0,
                        swizzle: view_swizzle,
                    },
                );
            } else {
                let is_3d = desc.ResourceDimension == D3D10DDIRESOURCE_TEXTURE3D;
                let is_cube = desc.ResourceDimension == D3D10DDIRESOURCE_TEXTURECUBE;
                let is_3d_or_cube = is_3d || is_cube;
                let (first_level, last_level) = if res.nr_samples > 1 {
                    (0u32, 0u32)
                } else {
                    let fl = desc.Data[0].min(res.mip_levels.saturating_sub(1));
                    let raw_mip_count = if is_3d_or_cube {
                        desc.Data[1]
                    } else {
                        desc.Data[2]
                    };
                    let mip_count = if raw_mip_count == 0 || raw_mip_count == u32::MAX {
                        res.mip_levels.saturating_sub(fl).max(1)
                    } else {
                        raw_mip_count
                    };
                    let ll = fl
                        .saturating_add(mip_count.saturating_sub(1))
                        .min(res.mip_levels.saturating_sub(1));
                    (fl, ll)
                };
                let first_layer = if is_3d {
                    0
                } else if is_cube {
                    if res.target == PipeTextureTarget::TextureCubeArray {
                        desc.Data[2].min(res.array_size.saturating_sub(1))
                    } else {
                        0
                    }
                } else {
                    desc.Data[1].min(res.array_size.saturating_sub(1))
                };
                let layer_count = if is_3d {
                    res.array_size.max(1)
                } else if is_cube {
                    if res.target == PipeTextureTarget::TextureCubeArray
                        && desc.Data[3] != 0
                        && desc.Data[3] != u32::MAX
                    {
                        desc.Data[3].saturating_mul(6)
                    } else {
                        res.array_size.saturating_sub(first_layer).max(1)
                    }
                } else if desc.Data[3] == 0 || desc.Data[3] == u32::MAX {
                    res.array_size.saturating_sub(first_layer).max(1)
                } else {
                    desc.Data[3]
                };
                let last_layer = first_layer
                    .saturating_add(layer_count.saturating_sub(1))
                    .min(res.array_size.saturating_sub(1));
                dev.encoder.create_sampler_view_with_target(
                    handle,
                    res.host_res_id,
                    res.target,
                    fmt,
                    first_layer as u16,
                    last_layer as u16,
                    first_level as u8,
                    last_level as u8,
                    swizzle,
                );
                dev.srv_metas.insert(
                    handle,
                    SrvMeta {
                        res_ptr: res as *mut UmdResource,
                        host_res_id: res.host_res_id,
                        tbo_alias_res_id: 0,
                        target: res.target,
                        pipe_format: fmt,
                        width: res.width,
                        height: res.height,
                        mip_levels: res.mip_levels,
                        first_level: first_level as u8,
                        last_level: last_level as u8,
                        first_layer,
                        last_layer,
                        swizzle,
                    },
                );
            }
            write_handle_u32(h_srv.pDrvPrivate, handle);
            return;
        }
    }
    write_handle_u32(h_srv.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_destroy_shader_resource_view(
    h_dev: D3D10DDI_HDEVICE,
    h_srv: D3D10DDI_HSHADERRESOURCEVIEW,
) {
    let handle = read_handle_u32(h_srv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            const SRV_STAGES: [PipeShaderType; 6] = [
                PipeShaderType::Vertex,
                PipeShaderType::Fragment,
                PipeShaderType::Geometry,
                PipeShaderType::TessCtrl,
                PipeShaderType::TessEval,
                PipeShaderType::Compute,
            ];
            for (stage_idx, &stage) in SRV_STAGES.iter().enumerate() {
                let mut touched = false;
                for slot in dev.bound_srvs[stage_idx].iter_mut() {
                    if *slot == handle {
                        *slot = 0;
                        touched = true;
                    }
                }
                if touched || dev.emitted_srvs[stage_idx].contains(&handle) {
                    dev.emit_sampler_views_if_changed(stage_idx, stage);
                }
            }
            dev.encoder
                .destroy_object(VirglObjectType::SamplerView, handle);
            if let Some(meta) = dev.srv_metas.remove(&handle) {
                // If this SRV held a ref on a `TboAlias` host buffer and the parent `UmdResource`
                // is still alive (note `umd_destroy_resource` removes `srv_metas` before freeing
                // `UmdResource`), release the alias once its refcount hits 0 so long-lived ring
                // buffers never leak host buffers or accumulate O(N) mirror copies.
                if meta.tbo_alias_res_id != 0 && !meta.res_ptr.is_null() {
                    let parent = &mut *meta.res_ptr;
                    let mut dead_alias_id = 0u32;
                    if let Some(idx) = parent
                        .tbo_alias_res
                        .iter()
                        .position(|a| a.host_res_id == meta.tbo_alias_res_id)
                    {
                        parent.tbo_alias_res[idx].ref_count =
                            parent.tbo_alias_res[idx].ref_count.saturating_sub(1);
                        if parent.tbo_alias_res[idx].ref_count == 0 {
                            dead_alias_id = parent.tbo_alias_res.swap_remove(idx).host_res_id;
                        }
                    }
                    if dead_alias_id != 0 {
                        let _ = dev.flush();
                        let _ = escape_destroy_resource(
                            dev.transport.as_mut(),
                            dev.ctx_id,
                            dead_alias_id,
                        );
                    }
                }
            }
        }
        write_handle_u32(h_srv.pDrvPrivate, 0);
    }
}

unsafe fn bind_uavs_for_stage(
    dev: &mut UmdDevice,
    stage: PipeShaderType,
    start_slot: UINT,
    num_uavs: UINT,
    uavs: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    if uavs.is_null() || num_uavs == 0 {
        return;
    }
    let stage_idx = pipe_shader_stage_idx(stage);
    let start = (start_slot as usize).min(16);
    let count = (num_uavs as usize).min(16 - start);
    if count == 0 {
        return;
    }
    let mut buffers = [VirglShaderBuffer::default(); 16];
    let mut images = [VirglShaderImage {
        format: PipeFormat::None,
        access: 0,
        layer_offset: 0,
        level_size: 0,
        res_handle: 0,
    }; 16];
    let mut has_buf = false;
    let mut has_img = false;
    for i in 0..count {
        let slot_idx = start + i;
        let prev_buf = dev.bound_uav_bufs[stage_idx][slot_idx];
        let prev_img = dev.bound_uav_imgs[stage_idx][slot_idx];
        let h = read_handle_u32((*uavs.add(i)).pDrvPrivate);
        if let Some(&meta) = dev.uav_metas.get(&h) {
            if meta.is_buffer {
                has_buf = true;
                if prev_img != 0 {
                    has_img = true;
                }
                dev.bound_uav_bufs[stage_idx][slot_idx] = meta.host_res_id;
                dev.bound_uav_imgs[stage_idx][slot_idx] = 0;
                buffers[i] = VirglShaderBuffer {
                    offset: meta.first_byte,
                    length: meta.byte_len,
                    res_handle: meta.host_res_id,
                };
            } else {
                has_img = true;
                if prev_buf != 0 {
                    has_buf = true;
                }
                dev.bound_uav_imgs[stage_idx][slot_idx] = meta.host_res_id;
                dev.bound_uav_bufs[stage_idx][slot_idx] = 0;
                images[i] = VirglShaderImage {
                    format: meta.pipe_format,
                    access: 0x03, // PIPE_IMAGE_ACCESS_READ_WRITE
                    layer_offset: (meta.first_layer & 0xFFFF) | ((meta.last_layer & 0xFFFF) << 16),
                    level_size: meta.mip_slice,
                    res_handle: meta.host_res_id,
                };
            }
        } else {
            if prev_buf != 0 {
                has_buf = true;
                dev.bound_uav_bufs[stage_idx][slot_idx] = 0;
            }
            if prev_img != 0 {
                has_img = true;
                dev.bound_uav_imgs[stage_idx][slot_idx] = 0;
            }
        }
    }
    if has_buf {
        dev.encoder
            .set_shader_buffers(stage, start_slot, &buffers[..count]);
    }
    if has_img {
        dev.encoder
            .set_shader_images(stage, start_slot, &images[..count]);
    }
}

unsafe extern "system" fn umd_set_render_targets(
    h_dev: D3D10DDI_HDEVICE,
    rtvs: *const D3D10DDI_HRENDERTARGETVIEW,
    num_rtvs: UINT,
    _clear_slots: UINT,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
    uavs: PVOID,
    _uav_initial_counts: PVOID,
    uav_start_slot: UINT,
    num_uavs: UINT,
    _uav_range_start: UINT,
    _uav_range_count: UINT,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut handles = [0u32; 8];
    let count = if !rtvs.is_null() {
        (num_rtvs as usize).min(8)
    } else {
        0
    };
    for i in 0..count {
        handles[i] = read_handle_u32((*rtvs.add(i)).pDrvPrivate);
    }
    let dsv = read_handle_u32(h_dsv.pDrvPrivate);
    dev.set_render_targets(&handles[..count], dsv);
    if !uavs.is_null() && num_uavs > 0 {
        bind_uavs_for_stage(
            dev,
            PipeShaderType::Fragment,
            uav_start_slot,
            num_uavs,
            uavs as *const D3D10DDI_HSHADERRESOURCEVIEW,
        );
    }
}

unsafe extern "system" fn umd_create_element_layout(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3D10DDIARG_CREATEELEMENTLAYOUT,
    h_layout: D3D10DDI_HELEMENTLAYOUT,
    _h_rt_layout: D3D10DDI_HRTELEMENTLAYOUT,
) {
    if args.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let desc = &*args;
    let mut elements = [VirglVertexElement {
        src_offset: 0,
        instance_divisor: 0,
        vertex_buffer_index: 0,
        src_format: PipeFormat::R32G32B32A32Float,
    }; 32];
    let mut populated = [false; 32];
    let mut slot_count = 0usize;
    if !desc.pVertexElements.is_null() && desc.NumElements > 0 {
        let mut max_reg = 0usize;
        for i in 0..(desc.NumElements as usize) {
            let el = &*desc.pVertexElements.add(i);
            max_reg = max_reg.max((el.InputRegister as usize).min(31));
        }
        slot_count = (max_reg + 1).max(desc.NumElements as usize).min(32);
        let mut running_offsets = [0u32; 32];
        for i in 0..(desc.NumElements as usize) {
            let el = &*desc.pVertexElements.add(i);
            let fmt = match DxgiFormat::from_u32(el.Format).to_pipe_format() {
                PipeFormat::None => PipeFormat::R32G32B32A32Float,
                f => f,
            };
            let slot_idx = (el.InputSlot as usize).min(31);
            let byte_offset = if el.AlignedByteOffset == 0xFFFF_FFFF {
                running_offsets[slot_idx]
            } else {
                el.AlignedByteOffset
            };
            let elem_bytes = fmt.bytes_per_pixel().max(1);
            running_offsets[slot_idx] = byte_offset.saturating_add(elem_bytes);
            let reg_idx = (el.InputRegister as usize).min(slot_count - 1);
            elements[reg_idx] = VirglVertexElement {
                src_offset: byte_offset,
                instance_divisor: if el.InputSlotClass == 1 {
                    el.InstanceDataStepRate
                } else {
                    0
                },
                vertex_buffer_index: el.InputSlot,
                src_format: fmt,
            };
            populated[reg_idx] = true;
        }
    }
    let meta = build_input_layout_vbo_remap(&mut elements[..slot_count], &populated[..slot_count]);
    let handle = dev.create_input_layout(&elements[..slot_count]);
    if meta.needs_vbo_remap {
        dev.input_layouts.insert(handle, meta);
    }
    write_handle_u32(h_layout.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_destroy_element_layout(
    h_dev: D3D10DDI_HDEVICE,
    h_layout: D3D10DDI_HELEMENTLAYOUT,
) {
    let handle = read_handle_u32(h_layout.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.input_layouts.remove(&handle);
            if dev.bound_input_layout == handle {
                dev.bound_input_layout = 0;
                dev.vbs_dirty = true;
            }
            dev.encoder
                .destroy_object(VirglObjectType::VertexElements, handle);
        }
        write_handle_u32(h_layout.pDrvPrivate, 0);
    }
}

fn map_d3d_blend_factor(v: UINT) -> PipeBlendFactor {
    match v {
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

fn map_d3d_blend_op(v: UINT) -> PipeBlendFunc {
    match v {
        1 => PipeBlendFunc::Add,
        2 => PipeBlendFunc::Subtract,
        3 => PipeBlendFunc::ReverseSubtract,
        4 => PipeBlendFunc::Min,
        5 => PipeBlendFunc::Max,
        _ => PipeBlendFunc::Add,
    }
}

fn map_d3d_logic_op(v: UINT) -> u8 {
    // Maps D3D11_1_DDI_LOGIC_OP (0..15) to Gallium PIPE_LOGICOP_* (0..15).
    match v {
        0 => 0,  // CLEAR
        1 => 15, // SET
        2 => 3,  // COPY
        3 => 12, // COPY_INVERTED
        4 => 5,  // NOOP
        5 => 10, // INVERT
        6 => 1,  // AND
        7 => 14, // NAND
        8 => 7,  // OR
        9 => 8,  // NOR
        10 => 6, // XOR
        11 => 9, // EQUIV
        12 => 2, // AND_REVERSE
        13 => 4, // AND_INVERTED
        14 => 11, // OR_REVERSE
        15 => 13, // OR_INVERTED
        _ => 3,
    }
}

fn map_d3d_compare_func(v: UINT) -> PipeCompareFunc {
    match v {
        1 => PipeCompareFunc::Never,
        2 => PipeCompareFunc::Less,
        3 => PipeCompareFunc::Equal,
        4 => PipeCompareFunc::Lequal,
        5 => PipeCompareFunc::Greater,
        6 => PipeCompareFunc::Notequal,
        7 => PipeCompareFunc::Gequal,
        8 => PipeCompareFunc::Always,
        _ => PipeCompareFunc::Always,
    }
}

fn map_d3d_stencil_op(v: UINT) -> PipeStencilOp {
    match v {
        1 => PipeStencilOp::Keep,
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

fn map_d3d_tex_wrap(v: UINT) -> PipeTexWrap {
    match v {
        1 => PipeTexWrap::Repeat,
        2 => PipeTexWrap::MirrorRepeat,
        3 => PipeTexWrap::ClampToEdge,
        4 => PipeTexWrap::ClampToBorder,
        // `PIPE_TEX_WRAP_MIRROR_CLAMP_TO_EDGE` triggers `VIRGL_ERROR_CTX_UNSUPPORTED_TEX_WRAP`
        // (setting `ctx->in_error = true`!) on host GL stacks without `ARB_texture_mirror_clamp_to_edge`.
        5 => PipeTexWrap::ClampToEdge,
        _ => PipeTexWrap::ClampToEdge,
    }
}

fn build_virgl_rasterizer(
    fill_mode: UINT,
    cull_mode: UINT,
    front_ccw: BOOL,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip_enable: BOOL,
    scissor_enable: BOOL,
    multisample_enable: BOOL,
) -> VirglRasterizerState {
    let poly_mode = if fill_mode == 2 {
        PipePolygonMode::Line
    } else {
        PipePolygonMode::Fill
    };
    let cull_face = match cull_mode {
        1 => PipeCullFace::None,
        2 => PipeCullFace::Front,
        3 => PipeCullFace::Back,
        _ => PipeCullFace::Back,
    };
    VirglRasterizerState {
        depth_clip: depth_clip_enable != 0,
        cull_face,
        fill_front: poly_mode,
        fill_back: poly_mode,
        scissor: scissor_enable != 0,
        front_ccw: front_ccw != 0,
        multisample: multisample_enable != 0,
        offset_units: depth_bias as f32,
        offset_scale: slope_scaled_depth_bias,
        offset_clamp: depth_bias_clamp,
        ..VirglRasterizerState::default()
    }
}

unsafe extern "system" fn umd_create_blend_state(
    h_dev: D3D10DDI_HDEVICE,
    desc: PVOID,
    h_blend: D3D10DDI_HBLENDSTATE,
    _h_rt_blend: D3D10DDI_HRTBLENDSTATE,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut state = VirglBlendState::default();
    if !desc.is_null() {
        let d = &*(desc as *const D3D10_1_DDI_BLEND_DESC);
        state.alpha_to_coverage = d.AlphaToCoverageEnable != 0;
        state.independent_blend_enable = d.IndependentBlendEnable != 0;
        for i in 0..VIRGL_MAX_COLOR_BUFS {
            let rt = if state.independent_blend_enable {
                &d.RenderTarget[i]
            } else {
                &d.RenderTarget[0]
            };
            state.rt[i] = VirglRtBlendState {
                blend_enable: rt.BlendEnable != 0,
                rgb_func: map_d3d_blend_op(rt.BlendOp),
                rgb_src_factor: map_d3d_blend_factor(rt.SrcBlend),
                rgb_dst_factor: map_d3d_blend_factor(rt.DestBlend),
                alpha_func: map_d3d_blend_op(rt.BlendOpAlpha),
                alpha_src_factor: map_d3d_blend_factor(rt.SrcBlendAlpha),
                alpha_dst_factor: map_d3d_blend_factor(rt.DestBlendAlpha),
                colormask: rt.RenderTargetWriteMask & 0x0f,
            };
        }
    }
    let handle = dev.create_blend_state(&state);
    write_handle_u32(h_blend.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_create_blend_state_11_1(
    h_dev: D3D10DDI_HDEVICE,
    desc: *const D3D11_1_DDI_BLEND_DESC,
    h_blend: D3D10DDI_HBLENDSTATE,
    _h_rt_blend: D3D10DDI_HRTBLENDSTATE,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut state = VirglBlendState::default();
    if !desc.is_null() {
        let d = &*desc;
        state.alpha_to_coverage = d.AlphaToCoverageEnable != 0;
        state.independent_blend_enable = d.IndependentBlendEnable != 0;
        state.logicop_enable = d.RenderTarget[0].LogicOpEnable != 0;
        state.logicop_func = map_d3d_logic_op(d.RenderTarget[0].LogicOp);
        for i in 0..VIRGL_MAX_COLOR_BUFS {
            let rt = if state.independent_blend_enable {
                &d.RenderTarget[i]
            } else {
                &d.RenderTarget[0]
            };
            state.rt[i] = VirglRtBlendState {
                blend_enable: rt.BlendEnable != 0,
                rgb_func: map_d3d_blend_op(rt.BlendOp),
                rgb_src_factor: map_d3d_blend_factor(rt.SrcBlend),
                rgb_dst_factor: map_d3d_blend_factor(rt.DestBlend),
                alpha_func: map_d3d_blend_op(rt.BlendOpAlpha),
                alpha_src_factor: map_d3d_blend_factor(rt.SrcBlendAlpha),
                alpha_dst_factor: map_d3d_blend_factor(rt.DestBlendAlpha),
                colormask: rt.RenderTargetWriteMask & 0x0f,
            };
        }
    }
    let handle = dev.create_blend_state(&state);
    write_handle_u32(h_blend.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_destroy_blend_state(
    h_dev: D3D10DDI_HDEVICE,
    h_blend: D3D10DDI_HBLENDSTATE,
) {
    let handle = read_handle_u32(h_blend.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if dev.bound_blend_handle == handle {
                dev.bound_blend_handle = 0;
            }
            dev.encoder.destroy_object(VirglObjectType::Blend, handle);
        }
        write_handle_u32(h_blend.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    desc: PVOID,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
    _h_rt_dsa: D3D10DDI_HRTDEPTHSTENCILSTATE,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut state = VirglDsaState::default();
    if !desc.is_null() {
        let d = &*(desc as *const D3D10_DDI_DEPTH_STENCIL_DESC);
        state.depth_enabled = d.DepthEnable != 0;
        state.depth_writemask = d.DepthWriteMask != 0;
        state.depth_func = map_d3d_compare_func(d.DepthFunc);
        let st_en = d.StencilEnable != 0;
        state.stencil_front = VirglStencilFace {
            enabled: st_en && d.FrontEnable != 0,
            func: map_d3d_compare_func(d.FrontFace.StencilFunc),
            fail_op: map_d3d_stencil_op(d.FrontFace.StencilFailOp),
            zpass_op: map_d3d_stencil_op(d.FrontFace.StencilPassOp),
            zfail_op: map_d3d_stencil_op(d.FrontFace.StencilDepthFailOp),
            valuemask: d.StencilReadMask,
            writemask: d.StencilWriteMask,
        };
        state.stencil_back = VirglStencilFace {
            enabled: st_en && d.BackEnable != 0,
            func: map_d3d_compare_func(d.BackFace.StencilFunc),
            fail_op: map_d3d_stencil_op(d.BackFace.StencilFailOp),
            zpass_op: map_d3d_stencil_op(d.BackFace.StencilPassOp),
            zfail_op: map_d3d_stencil_op(d.BackFace.StencilDepthFailOp),
            valuemask: d.StencilReadMask,
            writemask: d.StencilWriteMask,
        };
    }
    let handle = dev.create_depth_stencil_state(&state);
    write_handle_u32(h_dsa.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_destroy_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
) {
    let handle = read_handle_u32(h_dsa.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if dev.bound_dsa_handle == handle {
                dev.bound_dsa_handle = 0;
            }
            dev.encoder.destroy_object(VirglObjectType::Dsa, handle);
        }
        write_handle_u32(h_dsa.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    desc: PVOID,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
    _h_rt_rs: D3D10DDI_HRTRASTERIZERSTATE,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let state = if !desc.is_null() {
        let d = &*(desc as *const D3D10_DDI_RASTERIZER_DESC);
        build_virgl_rasterizer(
            d.FillMode,
            d.CullMode,
            d.FrontCounterClockwise,
            d.DepthBias,
            d.DepthBiasClamp,
            d.SlopeScaledDepthBias,
            d.DepthClipEnable,
            d.ScissorEnable,
            d.MultisampleEnable,
        )
    } else {
        VirglRasterizerState::default()
    };
    let handle = dev.create_rasterizer_state(&state);
    write_handle_u32(h_rs.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_create_rasterizer_state_11_1(
    h_dev: D3D10DDI_HDEVICE,
    desc: *const D3D11_1_DDI_RASTERIZER_DESC,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
    h_rt_rs: D3D10DDI_HRTRASTERIZERSTATE,
) {
    // Prefix 0..40 of D3D11_1_DDI_RASTERIZER_DESC is identical to D3D10_DDI_RASTERIZER_DESC.
    umd_create_rasterizer_state(h_dev, desc as PVOID, h_rs, h_rt_rs);
}

unsafe extern "system" fn umd_create_rasterizer_state_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    desc: *const D3DWDDM2_0DDI_RASTERIZER_DESC,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
    h_rt_rs: D3D10DDI_HRTRASTERIZERSTATE,
) {
    // Prefix 0..40 of D3DWDDM2_0DDI_RASTERIZER_DESC is identical to D3D10_DDI_RASTERIZER_DESC.
    umd_create_rasterizer_state(h_dev, desc as PVOID, h_rs, h_rt_rs);
}

unsafe extern "system" fn umd_destroy_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
) {
    let handle = read_handle_u32(h_rs.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            let mut need_default_rs = false;
            if dev.bound_rs_handle == handle {
                dev.bound_rs_handle = dev.default_rs_handle;
                need_default_rs = true;
            }
            if dev.emitted_rs_handle == handle {
                need_default_rs = true;
            }
            dev.rs_scissor_enabled.remove(&handle);
            dev.rs_states.remove(&handle);
            // Destroy any synthesized clip-plane rasterizer variants belonging to `handle` so
            // host VirGL object handles never leak.
            let mut idx = 0usize;
            while idx < dev.rs_clip_variants.len() {
                if dev.rs_clip_variants[idx].0 == handle {
                    let (_, _, var_h) = dev.rs_clip_variants.swap_remove(idx);
                    if dev.emitted_rs_handle == var_h {
                        need_default_rs = true;
                    }
                    if need_default_rs && dev.default_rs_handle != 0 {
                        dev.emitted_rs_handle = dev.default_rs_handle;
                        dev.encoder
                            .bind_object(VirglObjectType::Rasterizer, dev.default_rs_handle);
                        need_default_rs = false;
                    }
                    dev.encoder
                        .destroy_object(VirglObjectType::Rasterizer, var_h);
                } else {
                    idx += 1;
                }
            }
            if need_default_rs && dev.default_rs_handle != 0 {
                dev.emitted_rs_handle = dev.default_rs_handle;
                dev.encoder
                    .bind_object(VirglObjectType::Rasterizer, dev.default_rs_handle);
            }
            dev.encoder
                .destroy_object(VirglObjectType::Rasterizer, handle);
        }
        write_handle_u32(h_rs.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_sampler(
    h_dev: D3D10DDI_HDEVICE,
    desc: PVOID,
    h_samp: D3D10DDI_HSAMPLER,
    _h_rt_samp: D3D10DDI_HRTSAMPLER,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut state = VirglSamplerState::default();
    if !desc.is_null() {
        let d = &*(desc as *const D3D10_DDI_SAMPLER_DESC);
        let f = d.Filter;
        // D3D10_DDI_FILTER bit encoding: bit 0=mip linear, bit 2=mag linear, bit 4=min linear,
        // bit 6=anisotropic, bit 7=comparison.
        let is_aniso = (f & 0x40) != 0;
        let is_cmp = (f & 0x80) != 0;
        state.min_img_filter = if is_aniso || (f & 0x10) != 0 {
            PipeTexFilter::Linear
        } else {
            PipeTexFilter::Nearest
        };
        state.mag_img_filter = if is_aniso || (f & 0x04) != 0 {
            PipeTexFilter::Linear
        } else {
            PipeTexFilter::Nearest
        };
        state.min_mip_filter = if is_aniso || (f & 0x01) != 0 {
            PipeTexMipFilter::Linear
        } else {
            PipeTexMipFilter::Nearest
        };
        state.wrap_s = map_d3d_tex_wrap(d.AddressU);
        state.wrap_t = map_d3d_tex_wrap(d.AddressV);
        state.wrap_r = map_d3d_tex_wrap(d.AddressW);
        state.lod_bias = d.MipLODBias;
        state.max_anisotropy = if is_aniso {
            d.MaxAnisotropy.min(16) as u8
        } else {
            0
        };
        state.compare_mode = is_cmp;
        state.compare_func = map_d3d_compare_func(d.ComparisonFunc);
        state.border_color = d.BorderColor;
        state.min_lod = d.MinLOD;
        state.max_lod = d.MaxLOD;
    }
    let handle = dev.alloc_handle();
    dev.encoder.create_sampler_state(handle, &state);
    write_handle_u32(h_samp.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_destroy_sampler(
    h_dev: D3D10DDI_HDEVICE,
    h_samp: D3D10DDI_HSAMPLER,
) {
    let handle = read_handle_u32(h_samp.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            for stage_samplers in &mut dev.bound_samplers {
                for slot in stage_samplers.iter_mut() {
                    if *slot == handle {
                        *slot = 0;
                    }
                }
            }
            for stage_idx in 0..6 {
                if dev.emitted_samplers[stage_idx].contains(&handle) {
                    dev.emitted_samplers[stage_idx].fill(0);
                    dev.emitted_sampler_counts[stage_idx] = 0;
                    dev.samplers_dirty[stage_idx] = true;
                }
            }
            dev.encoder
                .destroy_object(VirglObjectType::SamplerState, handle);
        }
        write_handle_u32(h_samp.pDrvPrivate, 0);
    }
}

#[repr(C)]
struct D3d10SignatureEntry {
    system_value: u32,
    register: u32,
    mask: u8,
    _pad: [u8; 3],
}

#[repr(C)]
struct D3d11_1SignatureEntry {
    system_value: u32,
    register: u32,
    mask: u8,
    stream: u8,
    _pad: u16,
    component_type: u32,
    min_precision: u32,
}

#[repr(C)]
struct StageIoSignaturesHeader {
    p_input_signature: *const u8,
    num_input_entries: u32,
}

unsafe fn extract_input_sys_values(
    interface_version: u32,
    sigs: PVOID,
    out_buf: &mut [(u32, u32); 64],
) -> usize {
    if sigs.is_null() {
        return 0;
    }
    let hdr = &*(sigs as *const StageIoSignaturesHeader);
    if hdr.p_input_signature.is_null() || hdr.num_input_entries == 0 {
        return 0;
    }
    let count = (hdr.num_input_entries as usize).min(64);
    let mut len = 0usize;
    if interface_version >= D3D11_1_DDI_INTERFACE_VERSION {
        let ptr = hdr.p_input_signature as *const D3d11_1SignatureEntry;
        for i in 0..count {
            let e = &*ptr.add(i);
            if e.system_value != 0 {
                out_buf[len] = (e.register, e.system_value);
                len += 1;
            }
        }
    } else {
        let ptr = hdr.p_input_signature as *const D3d10SignatureEntry;
        for i in 0..count {
            let e = &*ptr.add(i);
            if e.system_value != 0 {
                out_buf[len] = (e.register, e.system_value);
                len += 1;
            }
        }
    }
    len
}

unsafe fn create_shader_common(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    sigs: PVOID,
) {
    if shader_code.is_null() {
        write_handle_u32(h_shader.pDrvPrivate, 0);
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        write_handle_u32(h_shader.pDrvPrivate, 0);
        return;
    };
    let num_dwords = (*shader_code.add(1) as usize).clamp(2, 65536);
    let raw_bytes = core::slice::from_raw_parts(shader_code as *const u8, num_dwords * 4);
    let mut sig_buf = [(0u32, 0u32); 64];
    let sig_len = extract_input_sys_values(dev.interface_version, sigs, &mut sig_buf);
    let handle = match dev.create_shader_from_dxbc_with_sigs(raw_bytes, &sig_buf[..sig_len]) {
        Ok(h) if h != 0 => {
            dev.report_diag(viogpu_abi::umd_diag_flags::SHADER_OK, 0, 0);
            h
        }
        _ => {
            dev.report_diag(viogpu_abi::umd_diag_flags::SHADER_FAIL, *shader_code, 0);
            0
        }
    };
    write_handle_u32(h_shader.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_create_vertex_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader, sigs);
}

unsafe extern "system" fn umd_create_pixel_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader, sigs);
}

unsafe extern "system" fn umd_create_compute_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
) {
    create_shader_common(h_dev, shader_code, h_shader, core::ptr::null_mut());
}

unsafe extern "system" fn umd_create_geometry_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader, sigs);
}

unsafe extern "system" fn umd_create_gs_with_so(
    h_dev: D3D10DDI_HDEVICE,
    _args: PVOID,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    _sigs: PVOID,
) {
    let _ = h_dev;
    write_handle_u32(h_shader.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_create_hull_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader, sigs);
}

unsafe extern "system" fn umd_create_domain_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader, sigs);
}

unsafe extern "system" fn umd_create_query(
    h_dev: D3D10DDI_HDEVICE,
    args: PVOID,
    h_query: D3D10DDI_HQUERY,
    _h_rt_query: D3D10DDI_HRTQUERY,
) {
    let query_type = if !args.is_null() {
        (*(args as *const D3D10DDIARG_CREATEQUERY)).Query
    } else {
        D3D10DDI_QUERY_EVENT
    };
    if let Some(dev) = get_dev(h_dev) {
        let handle = dev.alloc_handle();
        dev.queries.insert(
            handle,
            QueryMeta {
                query_type,
                submitted_fence: 0,
                needs_flush: false,
            },
        );
        write_handle_u32(h_query.pDrvPrivate, handle);
    } else {
        write_handle_u32(h_query.pDrvPrivate, 1);
    }
}

unsafe extern "system" fn umd_destroy_query(
    h_dev: D3D10DDI_HDEVICE,
    h_query: D3D10DDI_HQUERY,
) {
    let handle = read_handle_u32(h_query.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.queries.remove(&handle);
        }
        write_handle_u32(h_query.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_query_begin(
    _h_dev: D3D10DDI_HDEVICE,
    _h_query: D3D10DDI_HQUERY,
) {
}

unsafe extern "system" fn umd_query_end(
    h_dev: D3D10DDI_HDEVICE,
    h_query: D3D10DDI_HQUERY,
) {
    let handle = read_handle_u32(h_query.pDrvPrivate);
    if handle == 0 {
        return;
    }
    if let Some(dev) = get_dev(h_dev) {
        let needs_flush = !dev.encoder.is_empty();
        let fence = if needs_flush {
            0
        } else {
            dev.last_submitted_fence
        };
        if let Some(q) = dev.queries.get_mut(&handle) {
            q.submitted_fence = fence;
            q.needs_flush = needs_flush;
        }
    }
}

unsafe extern "system" fn umd_create_uav(
    h_dev: D3D10DDI_HDEVICE,
    args: PVOID,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
    _h_rt_uav: D3D10DDI_HRTSHADERRESOURCEVIEW,
) {
    if args.is_null() {
        write_handle_u32(h_uav.pDrvPrivate, 0);
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        write_handle_u32(h_uav.pDrvPrivate, 0);
        return;
    };
    let desc = &*(args as *const D3DWDDM2_0DDIARG_CREATEUNORDEREDACCESSVIEW);
    if let Some(res) = get_res(desc.hDrvResource) {
        if res.host_res_id != 0 {
            let handle = dev.alloc_handle();
            let (fmt, _) = resolve_view_pipe_format(desc.Format, res);
            let is_buffer = desc.ResourceDimension == D3D10DDIRESOURCE_BUFFER;
            let is_structured_uav = is_buffer && desc.Format == 0 && res.byte_stride > 0;
            let elem_stride = if is_structured_uav {
                res.byte_stride.max(4)
            } else if is_buffer && (desc.Data[2] & 1) != 0 {
                4u32 // D3D11_BUFFER_UAV_FLAG_RAW
            } else {
                fmt.bytes_per_pixel().max(1)
            };
            let (mip_slice, first_layer, last_layer, first_byte, byte_len) = if is_buffer {
                let first_elem = desc.Data[0];
                let num_elems = desc.Data[1].max(1);
                let fb = first_elem
                    .saturating_mul(elem_stride)
                    .min(res.width.saturating_sub(1));
                let bl = num_elems
                    .saturating_mul(elem_stride)
                    .min(res.width.saturating_sub(fb))
                    .max(1);
                (0, 0, 0, fb, bl)
            } else {
                let mip = desc.Data[0].min(res.mip_levels.saturating_sub(1));
                let fl = desc.Data[1].min(res.array_size.saturating_sub(1));
                let cnt = if desc.Data[2] == 0 || desc.Data[2] == u32::MAX {
                    1
                } else {
                    desc.Data[2]
                };
                let ll = fl
                    .saturating_add(cnt.saturating_sub(1))
                    .min(res.array_size.saturating_sub(1));
                (mip, fl, ll, 0, res.byte_size as u32)
            };
            dev.uav_metas.insert(
                handle,
                UavMeta {
                    res_ptr: res as *mut UmdResource,
                    host_res_id: res.host_res_id,
                    pipe_format: fmt,
                    is_buffer,
                    width: res.width,
                    height: res.height,
                    depth: res.depth,
                    mip_slice,
                    first_layer,
                    last_layer,
                    first_byte,
                    byte_len,
                },
            );
            write_handle_u32(h_uav.pDrvPrivate, handle);
            return;
        }
    }
    write_handle_u32(h_uav.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_destroy_uav(
    h_dev: D3D10DDI_HDEVICE,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
) {
    let handle = read_handle_u32(h_uav.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.uav_metas.remove(&handle);
        }
        write_handle_u32(h_uav.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_cs_set_uavs(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_uavs: UINT,
    uavs: *const D3D10DDI_HSHADERRESOURCEVIEW,
    _initial_counts: *const UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        bind_uavs_for_stage(dev, PipeShaderType::Compute, start_slot, num_uavs, uavs);
    }
}

unsafe extern "system" fn umd_clear_uav_uint(
    h_dev: D3D10DDI_HDEVICE,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
    values: *const [u32; 4],
) {
    if values.is_null() {
        return;
    }
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let handle = read_handle_u32(h_uav.pDrvPrivate);
    if let Some(&meta) = dev.uav_metas.get(&handle) {
        if meta.host_res_id != 0 {
            let w = (meta.width >> meta.mip_slice).max(1);
            let h = if meta.is_buffer {
                1
            } else {
                (meta.height >> meta.mip_slice).max(1)
            };
            let d = if meta.is_buffer {
                1
            } else {
                meta.last_layer
                    .saturating_sub(meta.first_layer)
                    .saturating_add(1)
                    .max(meta.depth)
            };
            dev.encoder.clear_texture(
                meta.host_res_id,
                meta.mip_slice,
                0,
                0,
                meta.first_layer,
                w,
                h,
                d,
                *values,
            );
        }
    }
}

unsafe extern "system" fn umd_clear_uav_float(
    h_dev: D3D10DDI_HDEVICE,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
    values: *const [f32; 4],
) {
    if values.is_null() {
        return;
    }
    let f = *values;
    let words = [f[0].to_bits(), f[1].to_bits(), f[2].to_bits(), f[3].to_bits()];
    umd_clear_uav_uint(h_dev, h_uav, &words);
}

unsafe extern "system" fn umd_check_counter_info(
    _h_dev: D3D10DDI_HDEVICE,
    p_info: PVOID,
) {
    if !p_info.is_null() {
        core::ptr::write_bytes(p_info as *mut u8, 0, 12);
    }
}

unsafe extern "system" fn umd_destroy_shader(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
) {
    let handle = read_handle_u32(h_shader.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            const SHADER_STAGES: [PipeShaderType; 6] = [
                PipeShaderType::Vertex,
                PipeShaderType::Fragment,
                PipeShaderType::Geometry,
                PipeShaderType::TessCtrl,
                PipeShaderType::TessEval,
                PipeShaderType::Compute,
            ];
            for (idx, &stage) in SHADER_STAGES.iter().enumerate() {
                if dev.active_shaders[idx] == handle {
                    dev.active_shaders[idx] = 0;
                    dev.samplers_dirty[idx] = true;
                    dev.encoder.bind_shader(0, stage);
                }
            }
            dev.encoder.destroy_object(VirglObjectType::Shader, handle);
            dev.shaders.remove(&handle);
            dev.shader_sampler_pairs.remove(&handle);
            dev.shader_clip_masks.remove(&handle);
            dev.shader_cs_block_sizes.remove(&handle);
        }
        write_handle_u32(h_shader.pDrvPrivate, 0);
    }
}

unsafe fn set_constant_buffers_stage(
    h_dev: D3D10DDI_HDEVICE,
    stage: PipeShaderType,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    if buffers.is_null() {
        return;
    }
    let stage_idx = pipe_shader_stage_idx(stage);
    for i in 0..(num_buffers as usize) {
        let ubo_idx = start_slot.saturating_add(i as u32).saturating_add(1);
        if ubo_idx >= 16 {
            break;
        }
        let h = *buffers.add(i);
        let (res_id, len) = get_res(h).map_or((0, 0), |r| (r.host_res_id, r.width));
        let eff_res = if len > 0 { res_id } else { 0 };
        let key = (eff_res, 0u32, len);
        if dev.bound_ubs[stage_idx][ubo_idx as usize] == key {
            continue;
        }
        dev.bound_ubs[stage_idx][ubo_idx as usize] = key;
        dev.encoder
            .set_uniform_buffer(stage, ubo_idx, 0, len, eff_res);
    }
}

unsafe extern "system" fn umd_vs_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(h_dev, PipeShaderType::Vertex, start_slot, num_buffers, buffers);
}

unsafe extern "system" fn umd_ps_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(
        h_dev,
        PipeShaderType::Fragment,
        start_slot,
        num_buffers,
        buffers,
    );
}

unsafe extern "system" fn umd_cs_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(h_dev, PipeShaderType::Compute, start_slot, num_buffers, buffers);
}

unsafe extern "system" fn umd_gs_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(
        h_dev,
        PipeShaderType::Geometry,
        start_slot,
        num_buffers,
        buffers,
    );
}

unsafe extern "system" fn umd_hs_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(
        h_dev,
        PipeShaderType::TessCtrl,
        start_slot,
        num_buffers,
        buffers,
    );
}

unsafe extern "system" fn umd_ds_set_constant_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
) {
    set_constant_buffers_stage(
        h_dev,
        PipeShaderType::TessEval,
        start_slot,
        num_buffers,
        buffers,
    );
}

unsafe fn set_shader_resources_stage(
    h_dev: D3D10DDI_HDEVICE,
    stage: PipeShaderType,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    if views.is_null() || num_views == 0 || start_slot >= 32 {
        return;
    }
    let stage_idx = pipe_shader_stage_idx(stage);
    let clamped_num = (num_views as usize).min(32 - start_slot as usize);
    for i in 0..clamped_num {
        let h = read_handle_u32((*views.add(i)).pDrvPrivate);
        let slot = (start_slot as usize) + i;
        dev.bound_srvs[stage_idx][slot] = h;
    }
    dev.emit_sampler_views_if_changed(stage_idx, stage);
}

unsafe extern "system" fn umd_vs_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(h_dev, PipeShaderType::Vertex, start_slot, num_views, views);
}

unsafe extern "system" fn umd_ps_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(
        h_dev,
        PipeShaderType::Fragment,
        start_slot,
        num_views,
        views,
    );
}

unsafe extern "system" fn umd_cs_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(h_dev, PipeShaderType::Compute, start_slot, num_views, views);
}

unsafe extern "system" fn umd_gs_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(h_dev, PipeShaderType::Geometry, start_slot, num_views, views);
}

unsafe extern "system" fn umd_hs_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(h_dev, PipeShaderType::TessCtrl, start_slot, num_views, views);
}

unsafe extern "system" fn umd_ds_set_shader_resources(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_views: UINT,
    views: *const D3D10DDI_HSHADERRESOURCEVIEW,
) {
    set_shader_resources_stage(h_dev, PipeShaderType::TessEval, start_slot, num_views, views);
}

fn pipe_shader_stage_idx(stage: PipeShaderType) -> usize {
    match stage {
        PipeShaderType::Vertex => 0,
        PipeShaderType::Fragment => 1,
        PipeShaderType::Geometry => 2,
        PipeShaderType::TessCtrl => 3,
        PipeShaderType::TessEval => 4,
        PipeShaderType::Compute => 5,
    }
}

unsafe fn set_samplers_stage(
    h_dev: D3D10DDI_HDEVICE,
    stage: PipeShaderType,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    if samplers.is_null() || num_samplers == 0 || start_slot >= 16 {
        return;
    }
    let stage_idx = pipe_shader_stage_idx(stage);
    let clamped_num = (num_samplers as usize).min(16 - start_slot as usize);
    let mut changed = false;
    for i in 0..clamped_num {
        let h = read_handle_u32((*samplers.add(i)).pDrvPrivate);
        let slot = (start_slot as usize) + i;
        if dev.bound_samplers[stage_idx][slot] != h {
            dev.bound_samplers[stage_idx][slot] = h;
            changed = true;
        }
    }
    if changed {
        dev.samplers_dirty[stage_idx] = true;
    }
    // Emit immediately only when the active shader has no remapped sampler pairs (avoiding
    // double emission right before `sync_sampler_bindings` overwrites the exact same slots).
    let active_sh = dev.active_shaders[stage_idx];
    let has_remap = active_sh != 0 && dev.shader_sampler_pairs.contains_key(&active_sh);
    if !has_remap {
        let mut active_len = 0usize;
        for slot in (0..16).rev() {
            if dev.bound_samplers[stage_idx][slot] != 0 {
                active_len = slot + 1;
                break;
            }
        }
        let bound = dev.bound_samplers[stage_idx];
        dev.emit_sampler_states_if_changed(stage_idx, stage, &bound[..active_len]);
    }
}

unsafe extern "system" fn umd_vs_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(h_dev, PipeShaderType::Vertex, start_slot, num_samplers, samplers);
}

unsafe extern "system" fn umd_ps_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(
        h_dev,
        PipeShaderType::Fragment,
        start_slot,
        num_samplers,
        samplers,
    );
}

unsafe extern "system" fn umd_cs_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(h_dev, PipeShaderType::Compute, start_slot, num_samplers, samplers);
}

unsafe extern "system" fn umd_gs_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(
        h_dev,
        PipeShaderType::Geometry,
        start_slot,
        num_samplers,
        samplers,
    );
}

unsafe extern "system" fn umd_hs_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(
        h_dev,
        PipeShaderType::TessCtrl,
        start_slot,
        num_samplers,
        samplers,
    );
}

unsafe extern "system" fn umd_ds_set_samplers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_samplers: UINT,
    samplers: *const D3D10DDI_HSAMPLER,
) {
    set_samplers_stage(
        h_dev,
        PipeShaderType::TessEval,
        start_slot,
        num_samplers,
        samplers,
    );
}

unsafe extern "system" fn umd_vs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[0] == handle {
            return;
        }
        dev.active_shaders[0] = handle;
        dev.samplers_dirty[0] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::Vertex);
    }
}

unsafe extern "system" fn umd_ps_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[1] == handle {
            return;
        }
        dev.active_shaders[1] = handle;
        dev.samplers_dirty[1] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::Fragment);
    }
}

unsafe extern "system" fn umd_cs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[5] == handle {
            return;
        }
        dev.active_shaders[5] = handle;
        dev.samplers_dirty[5] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::Compute);
    }
}

unsafe extern "system" fn umd_gs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[2] == handle {
            return;
        }
        dev.active_shaders[2] = handle;
        dev.samplers_dirty[2] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::Geometry);
    }
}

unsafe extern "system" fn umd_hs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[3] == handle {
            return;
        }
        dev.active_shaders[3] = handle;
        dev.samplers_dirty[3] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::TessCtrl);
    }
}

unsafe extern "system" fn umd_ds_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_shader.pDrvPrivate);
        if dev.active_shaders[4] == handle {
            return;
        }
        dev.active_shaders[4] = handle;
        dev.samplers_dirty[4] = true;
        dev.encoder.bind_shader(handle, PipeShaderType::TessEval);
    }
}

unsafe extern "system" fn umd_vs_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_vs_set_shader(h_dev, h_shader);
}

unsafe extern "system" fn umd_ps_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_ps_set_shader(h_dev, h_shader);
}

unsafe extern "system" fn umd_gs_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_gs_set_shader(h_dev, h_shader);
}

unsafe extern "system" fn umd_hs_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_hs_set_shader(h_dev, h_shader);
}

unsafe extern "system" fn umd_ds_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_ds_set_shader(h_dev, h_shader);
}

unsafe extern "system" fn umd_cs_set_shader_with_ifaces(
    h_dev: D3D10DDI_HDEVICE,
    h_shader: D3D10DDI_HSHADER,
    _num_ifaces: UINT,
    _ifaces: PVOID,
    _iface_data: PVOID,
) {
    umd_cs_set_shader(h_dev, h_shader);
}

unsafe fn log_draw_trace(dev: &mut UmdDevice, kind: &str, count: u32) {
    if dev.diag_log_lines >= 24 {
        return;
    }
    let rtv0 = dev.active_rtv_handles.first().copied().unwrap_or(0);
    let rtv0_res = dev.surfaces.get(&rtv0).copied().unwrap_or(0);
    let vb0 = dev.bound_vbs[0].res_handle;
    let line = format!(
        "DRW{kind} c{} n={} vs={} ps={} rtv={}({}) vb={} vp={}x{}",
        dev.ctx_id,
        count,
        dev.active_shaders[0],
        dev.active_shaders[1],
        rtv0,
        rtv0_res,
        vb0,
        dev.last_vp_wh.0,
        dev.last_vp_wh.1
    );
    dev.log_trace(&line);
}

unsafe extern "system" fn umd_draw(h_dev: D3D10DDI_HDEVICE, count: UINT, start: UINT) {
    if let Some(dev) = get_dev(h_dev) {
        dev.draw(count, start);
        mark_active_rtvs_dirty_for_aperture(dev);
        dev.report_diag(viogpu_abi::umd_diag_flags::DRAW_CALLED, 0, 3);
        log_draw_trace(dev, "", count);
        dev.maybe_auto_flush();
    }
}

unsafe extern "system" fn umd_draw_indexed(
    h_dev: D3D10DDI_HDEVICE,
    index_count: UINT,
    start_index: UINT,
    base_vertex: i32,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.draw_indexed(index_count, start_index, base_vertex);
        mark_active_rtvs_dirty_for_aperture(dev);
        dev.report_diag(viogpu_abi::umd_diag_flags::DRAW_CALLED, 0, 3);
        log_draw_trace(dev, "I", index_count);
        dev.maybe_auto_flush();
    }
}

unsafe extern "system" fn umd_draw_instanced(
    h_dev: D3D10DDI_HDEVICE,
    vtx_per_inst: UINT,
    inst_count: UINT,
    start_vtx: UINT,
    start_inst: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.draw_instanced(vtx_per_inst, inst_count, start_vtx, start_inst);
        mark_active_rtvs_dirty_for_aperture(dev);
        dev.report_diag(viogpu_abi::umd_diag_flags::DRAW_CALLED, 0, 3);
        log_draw_trace(dev, "N", vtx_per_inst);
        dev.maybe_auto_flush();
    }
}

unsafe extern "system" fn umd_draw_indexed_instanced(
    h_dev: D3D10DDI_HDEVICE,
    idx_per_inst: UINT,
    inst_count: UINT,
    start_idx: UINT,
    base_vtx: i32,
    start_inst: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.draw_indexed_instanced(idx_per_inst, inst_count, start_idx, base_vtx, start_inst);
        mark_active_rtvs_dirty_for_aperture(dev);
        dev.report_diag(viogpu_abi::umd_diag_flags::DRAW_CALLED, 0, 3);
        dev.maybe_auto_flush();
    }
}

unsafe extern "system" fn umd_ia_set_input_layout(
    h_dev: D3D10DDI_HDEVICE,
    h_layout: D3D10DDI_HELEMENTLAYOUT,
) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = read_handle_u32(h_layout.pDrvPrivate);
        if dev.bound_input_layout == handle {
            return;
        }
        dev.bound_input_layout = handle;
        dev.vbs_dirty = true;
        dev.encoder
            .bind_object(VirglObjectType::VertexElements, handle);
    }
}

unsafe extern "system" fn umd_ia_set_vertex_buffers(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    strides: *const UINT,
    offsets: *const UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        if buffers.is_null() || strides.is_null() || offsets.is_null() || num_buffers == 0 {
            return;
        }
        let mut changed = false;
        for i in 0..(num_buffers as usize) {
            let slot = (start_slot as usize).saturating_add(i);
            if slot < dev.bound_vbs.len() {
                let res_handle = get_res(*buffers.add(i)).map_or(0, |r| r.host_res_id);
                let vb = VirglVertexBuffer {
                    stride: *strides.add(i),
                    offset: *offsets.add(i),
                    res_handle,
                };
                if dev.bound_vbs[slot] != vb {
                    dev.bound_vbs[slot] = vb;
                    changed = true;
                }
            }
        }
        let end_slot = (start_slot as usize)
            .saturating_add(num_buffers as usize)
            .min(dev.bound_vbs.len());
        if end_slot > dev.bound_vb_count {
            dev.bound_vb_count = end_slot;
            changed = true;
        }
        if changed {
            dev.vbs_dirty = true;
        }
    }
}

unsafe extern "system" fn umd_ia_set_index_buffer(
    h_dev: D3D10DDI_HDEVICE,
    h_buf: D3D10DDI_HRESOURCE,
    format: UINT,
    offset: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        let index_size = if format == DxgiFormat::R16Uint as u32 {
            2
        } else {
            4
        };
        let res_handle = get_res(h_buf).map_or(0, |r| r.host_res_id);
        if dev.ib_bound_once
            && dev.bound_ib_res == res_handle
            && dev.current_index_size == index_size
            && dev.bound_ib_base_offset == offset
            && dev.bound_ib_effective_offset == offset
        {
            return;
        }
        dev.ib_bound_once = true;
        dev.current_index_size = index_size;
        dev.bound_ib_res = res_handle;
        dev.bound_ib_base_offset = offset;
        dev.bound_ib_effective_offset = offset;
        dev.encoder
            .set_index_buffer(res_handle, index_size, offset);
    }
}

unsafe extern "system" fn umd_ia_set_topology(h_dev: D3D10DDI_HDEVICE, topology: UINT) {
    if let Some(dev) = get_dev(h_dev) {
        dev.set_topology(topology);
    }
}

unsafe extern "system" fn umd_set_blend_state(
    h_dev: D3D10DDI_HDEVICE,
    h_blend: D3D10DDI_HBLENDSTATE,
    blend_factor: *const [f32; 4],
    sample_mask: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        let h = read_handle_u32(h_blend.pDrvPrivate);
        let eff = if h != 0 { h } else { dev.default_blend_handle };
        if dev.bound_blend_handle != eff {
            dev.bound_blend_handle = eff;
            dev.encoder.bind_object(VirglObjectType::Blend, eff);
        }
        if !blend_factor.is_null() {
            let bf = *blend_factor;
            let bits = [
                bf[0].to_bits(),
                bf[1].to_bits(),
                bf[2].to_bits(),
                bf[3].to_bits(),
            ];
            if !dev.bound_blend_color_valid || dev.bound_blend_color_bits != bits {
                dev.bound_blend_color_valid = true;
                dev.bound_blend_color_bits = bits;
                dev.encoder.set_blend_color(bf);
            }
        }
        if dev.bound_sample_mask != sample_mask {
            dev.bound_sample_mask = sample_mask;
            dev.encoder.set_sample_mask(sample_mask);
        }
    }
}

unsafe extern "system" fn umd_set_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
    stencil_ref: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        let h = read_handle_u32(h_dsa.pDrvPrivate);
        let eff = if h != 0 { h } else { dev.default_dsa_handle };
        if dev.bound_dsa_handle != eff {
            dev.bound_dsa_handle = eff;
            dev.encoder.bind_object(VirglObjectType::Dsa, eff);
        }
        let sref = (stencil_ref & 0xff) as u8;
        if !dev.bound_stencil_ref_valid || dev.bound_stencil_ref != sref {
            dev.bound_stencil_ref_valid = true;
            dev.bound_stencil_ref = sref;
            dev.encoder.set_stencil_ref(sref, sref);
        }
    }
}

unsafe extern "system" fn umd_set_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
) {
    if let Some(dev) = get_dev(h_dev) {
        let h = read_handle_u32(h_rs.pDrvPrivate);
        let eff = if h != 0 { h } else { dev.default_rs_handle };
        dev.bound_rs_handle = eff;
        if dev.emitted_rs_handle != eff {
            dev.emitted_rs_handle = eff;
            dev.encoder.bind_object(VirglObjectType::Rasterizer, eff);
        }
    }
}

unsafe extern "system" fn umd_set_viewports(
    h_dev: D3D10DDI_HDEVICE,
    num_viewports: UINT,
    _clear_viewports: UINT,
    viewports: *const D3D10_DDI_VIEWPORT,
) {
    if let Some(dev) = get_dev(h_dev) {
        if viewports.is_null() || num_viewports == 0 {
            return;
        }
        let clamped_vps = (num_viewports as usize).min(16);
        let mut changed = dev.bound_vp_count != clamped_vps;
        let mut vps = [VirglViewport {
            scale: [0.0; 3],
            translate: [0.0; 3],
        }; 16];
        for i in 0..clamped_vps {
            let v = &*viewports.add(i);
            if i == 0 {
                dev.last_vp_wh = (v.Width as u32, v.Height as u32);
            }
            let vp = VirglViewport::from_d3d11(
                v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth,
            );
            vps[i] = vp;
            if !changed && !viewports_bit_eq(&dev.bound_viewports[i], &vp) {
                changed = true;
            }
        }
        if changed {
            dev.bound_viewports[..clamped_vps].copy_from_slice(&vps[..clamped_vps]);
            dev.bound_vp_count = clamped_vps;
            dev.encoder.set_viewport_state(0, &vps[..clamped_vps]);
        }
    }
}

unsafe extern "system" fn umd_set_scissor_rects(
    h_dev: D3D10DDI_HDEVICE,
    num_rects: UINT,
    _clear_rects: UINT,
    rects: *const RECT,
) {
    if let Some(dev) = get_dev(h_dev) {
        if rects.is_null() || num_rects == 0 {
            if dev.active_scissor_count != 0 {
                let empty = VirglScissor {
                    minx: 0,
                    miny: 0,
                    maxx: 0,
                    maxy: 0,
                };
                dev.active_scissors[0] = empty;
                dev.active_scissor_count = 0;
                dev.encoder.set_scissor_state(0, &[empty]);
            }
            return;
        }
        let clamped_rects = (num_rects as usize).min(16);
        let mut changed = dev.active_scissor_count != clamped_rects;
        let mut out = [VirglScissor {
            minx: 0,
            miny: 0,
            maxx: 0,
            maxy: 0,
        }; 16];
        for i in 0..clamped_rects {
            let r = &*rects.add(i);
            let minx = r.left.clamp(0, 65535) as u16;
            let miny = r.top.clamp(0, 65535) as u16;
            let maxx = (r.right.clamp(0, 65535) as u16).max(minx);
            let maxy = (r.bottom.clamp(0, 65535) as u16).max(miny);
            let sc = VirglScissor {
                minx,
                miny,
                maxx,
                maxy,
            };
            out[i] = sc;
            if !changed && dev.active_scissors[i] != sc {
                changed = true;
            }
        }
        if changed {
            dev.active_scissors[..clamped_rects].copy_from_slice(&out[..clamped_rects]);
            dev.active_scissor_count = clamped_rects;
            dev.encoder.set_scissor_state(0, &out[..clamped_rects]);
        }
    }
}

unsafe fn clear_specific_rtv(
    dev: &mut UmdDevice,
    rtv_handle: u32,
    rgba: [f32; 4],
    respect_scissor: bool,
) {
    // `virglrenderer`'s `vrend_clear` enables `GL_SCISSOR_TEST` whenever the currently bound
    // rasterizer state has `scissor == true`. Full-target D3D11 clears (`ClearRenderTargetView`
    // and `ClearView(pRects=NULL)`) must ignore scissor, so temporarily bind `default_rs_handle`.
    let disable_scissor =
        !respect_scissor && dev.bound_rs_has_scissor() && dev.default_rs_handle != 0;
    let saved_emitted_rs = dev.emitted_rs_handle;
    if disable_scissor {
        dev.emitted_rs_handle = dev.default_rs_handle;
        dev.encoder
            .bind_object(VirglObjectType::Rasterizer, dev.default_rs_handle);
    }

    if rtv_handle != 0 {
        if let Some(&res_ptr) = dev.rtv_resources.get(&rtv_handle) {
            mark_resource_dirty_for_aperture(dev, res_ptr);
        }
        if let Some(slot) = dev.active_rtv_handles.iter().position(|&h| h == rtv_handle) {
            let mask = PipeClearFlags::COLOR0 << (slot as u32);
            dev.encoder.clear(mask, rgba, 1.0, 0);
        } else {
            // Temporarily bind the requested offscreen RTV, clear COLOR0, then restore previous framebuffer.
            let mut prev_rtvs = [0u32; 8];
            let prev_cnt = dev.active_rtv_handles.len().min(8);
            prev_rtvs[..prev_cnt].copy_from_slice(&dev.active_rtv_handles[..prev_cnt]);
            let prev_dsv = dev.active_dsv_handle;
            dev.encoder.set_framebuffer_state(0, &[rtv_handle]);
            dev.encoder.clear(PipeClearFlags::COLOR0, rgba, 1.0, 0);
            dev.encoder.set_framebuffer_state(prev_dsv, &prev_rtvs[..prev_cnt]);
        }
    } else {
        dev.clear_render_target(rgba);
    }

    if disable_scissor && saved_emitted_rs != 0 {
        dev.emitted_rs_handle = saved_emitted_rs;
        dev.encoder
            .bind_object(VirglObjectType::Rasterizer, saved_emitted_rs);
    }
}

unsafe fn clear_specific_dsv(
    dev: &mut UmdDevice,
    dsv_handle: u32,
    flags: UINT,
    depth: f32,
    stencil: u8,
    respect_scissor: bool,
) {
    let disable_scissor =
        !respect_scissor && dev.bound_rs_has_scissor() && dev.default_rs_handle != 0;
    let saved_emitted_rs = dev.emitted_rs_handle;
    if disable_scissor {
        dev.emitted_rs_handle = dev.default_rs_handle;
        dev.encoder
            .bind_object(VirglObjectType::Rasterizer, dev.default_rs_handle);
    }

    if dsv_handle != 0 && dsv_handle != dev.active_dsv_handle {
        let mut prev_rtvs = [0u32; 8];
        let prev_cnt = dev.active_rtv_handles.len().min(8);
        prev_rtvs[..prev_cnt].copy_from_slice(&dev.active_rtv_handles[..prev_cnt]);
        let prev_dsv = dev.active_dsv_handle;
        dev.encoder.set_framebuffer_state(dsv_handle, &[]);
        dev.clear_depth_stencil(flags, depth, stencil);
        dev.encoder.set_framebuffer_state(prev_dsv, &prev_rtvs[..prev_cnt]);
    } else {
        dev.clear_depth_stencil(flags, depth, stencil);
    }

    if disable_scissor && saved_emitted_rs != 0 {
        dev.emitted_rs_handle = saved_emitted_rs;
        dev.encoder
            .bind_object(VirglObjectType::Rasterizer, saved_emitted_rs);
    }
}

unsafe extern "system" fn umd_clear_rtv(
    h_dev: D3D10DDI_HDEVICE,
    h_rtv: D3D10DDI_HRENDERTARGETVIEW,
    color: *const [f32; 4],
) {
    if let Some(dev) = get_dev(h_dev) {
        let rgba = if color.is_null() {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            *color
        };
        let rtv_handle = read_handle_u32(h_rtv.pDrvPrivate);
        clear_specific_rtv(dev, rtv_handle, rgba, false);
        dev.report_diag(viogpu_abi::umd_diag_flags::CLEAR_CALLED, 0, 0);
        if dev.diag_log_lines < 24 {
            let res_id = dev.surfaces.get(&rtv_handle).copied().unwrap_or(0);
            let line = format!(
                "CLR c{} rtv={}({}) {:.2},{:.2},{:.2},{:.2}",
                dev.ctx_id, rtv_handle, res_id, rgba[0], rgba[1], rgba[2], rgba[3]
            );
            dev.log_trace(&line);
        }
    }
}

unsafe extern "system" fn umd_clear_dsv(
    h_dev: D3D10DDI_HDEVICE,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
    flags: UINT,
    depth: f32,
    stencil: u8,
) {
    if let Some(dev) = get_dev(h_dev) {
        let dsv_handle = read_handle_u32(h_dsv.pDrvPrivate);
        clear_specific_dsv(dev, dsv_handle, flags, depth, stencil, false);
    }
}

unsafe extern "system" fn umd_flush(h_dev: D3D10DDI_HDEVICE) {
    if let Some(dev) = get_dev(h_dev) {
        flush_and_sync_dirty_aperture(dev);
    }
}

unsafe extern "system" fn umd_flush_11_1(h_dev: D3D10DDI_HDEVICE, _flush_flags: UINT) -> BOOL {
    if let Some(dev) = get_dev(h_dev) {
        flush_and_sync_dirty_aperture(dev);
    }
    1
}

unsafe extern "system" fn umd_flush_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    _context_type: UINT,
    _flush_flags: UINT,
) -> BOOL {
    if let Some(dev) = get_dev(h_dev) {
        flush_and_sync_dirty_aperture(dev);
    }
    1
}

// ---------------------------------------------------------------------------
// D3D11.1, WDDM 1.3 & WDDM 2.0 Extended Device DDIs
// ---------------------------------------------------------------------------

unsafe fn set_constant_buffers_stage_11_1(
    h_dev: D3D10DDI_HDEVICE,
    stage: PipeShaderType,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    if buffers.is_null() {
        return;
    }
    let stage_idx = pipe_shader_stage_idx(stage);
    for i in 0..(num_buffers as usize) {
        let ubo_idx = start_slot.saturating_add(i as u32).saturating_add(1);
        if ubo_idx >= 16 {
            break;
        }
        let h = *buffers.add(i);
        let (res_id, total_len) = get_res(h).map_or((0, 0), |r| (r.host_res_id, r.width));
        let byte_offset = if !first_constants.is_null() {
            (*first_constants.add(i)).saturating_mul(16)
        } else {
            0
        };
        let byte_len = if !num_constants.is_null() {
            let req = (*num_constants.add(i)).saturating_mul(16);
            if req > 0 {
                req.min(total_len.saturating_sub(byte_offset))
            } else {
                total_len.saturating_sub(byte_offset)
            }
        } else {
            total_len.saturating_sub(byte_offset)
        };
        let eff_res = if byte_len > 0 { res_id } else { 0 };
        let key = (eff_res, byte_offset, byte_len);
        if dev.bound_ubs[stage_idx][ubo_idx as usize] == key {
            continue;
        }
        dev.bound_ubs[stage_idx][ubo_idx as usize] = key;
        dev.encoder.set_uniform_buffer(
            stage,
            ubo_idx,
            byte_offset,
            byte_len,
            eff_res,
        );
    }
}

unsafe extern "system" fn umd_vs_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::Vertex,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_ps_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::Fragment,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_gs_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::Geometry,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_hs_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::TessCtrl,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_ds_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::TessEval,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_cs_set_constant_buffers_11_1(
    h_dev: D3D10DDI_HDEVICE,
    start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    first_constants: *const UINT,
    num_constants: *const UINT,
) {
    set_constant_buffers_stage_11_1(
        h_dev,
        PipeShaderType::Compute,
        start_slot,
        num_buffers,
        buffers,
        first_constants,
        num_constants,
    );
}

unsafe extern "system" fn umd_resource_copy_region_11_1(
    h_dev: D3D10DDI_HDEVICE,
    h_dst: D3D10DDI_HRESOURCE,
    dst_subres: UINT,
    dst_x: UINT,
    dst_y: UINT,
    dst_z: UINT,
    h_src: D3D10DDI_HRESOURCE,
    src_subres: UINT,
    src_box: *const D3D10_DDI_BOX,
    _copy_flags: UINT,
) {
    umd_resource_copy_region(
        h_dev, h_dst, dst_subres, dst_x, dst_y, dst_z, h_src, src_subres, src_box,
    );
}

unsafe extern "system" fn umd_resource_update_subresource_up_11_1(
    h_dev: D3D10DDI_HDEVICE,
    h_dst_res: D3D10DDI_HRESOURCE,
    dst_subresource: UINT,
    dst_box: *const D3D10_DDI_BOX,
    src_data: PVOID,
    src_row_pitch: UINT,
    src_depth_pitch: UINT,
    _copy_flags: UINT,
) {
    umd_resource_update_subresource_up(
        h_dev,
        h_dst_res,
        dst_subresource,
        dst_box,
        src_data,
        src_row_pitch,
        src_depth_pitch,
    );
}

unsafe extern "system" fn umd_discard(
    _h_dev: D3D10DDI_HDEVICE,
    _handle_type: UINT,
    _h_resource_or_view: PVOID,
    _rects: *const RECT,
    _num_rects: UINT,
) {
}

unsafe extern "system" fn umd_assign_debug_binary(
    _h_dev: D3D10DDI_HDEVICE,
    _h_shader: D3D10DDI_HSHADER,
    _binary_size: UINT,
    _p_binary: PVOID,
) {
}

unsafe extern "system" fn umd_check_direct_flip_support(
    _h_dev: D3D10DDI_HDEVICE,
    _h_res1: D3D10DDI_HRESOURCE,
    _h_res2: D3D10DDI_HRESOURCE,
    _flags: UINT,
    p_supported: *mut BOOL,
) {
    if p_supported.is_null() {
        return;
    }
    // VirtIO-GPU exposes a single composited scanout without hardware MPO/DirectFlip planes.
    // Returning FALSE keeps Windows 11 DWM in unified composition mode so overlapping toast
    // notifications and taskbar updates never suffer DirectFlip handoff clipping or flickering.
    *p_supported = 0;
}

fn is_integer_pipe_format(fmt: PipeFormat) -> bool {
    matches!(
        fmt,
        PipeFormat::R32G32B32A32Uint
            | PipeFormat::R16G16B16A16Uint
            | PipeFormat::R32G32Uint
            | PipeFormat::R10G10B10A2Uint
            | PipeFormat::R8G8B8A8Uint
            | PipeFormat::R16G16Uint
            | PipeFormat::R32Uint
            | PipeFormat::R8G8Uint
            | PipeFormat::R16Uint
            | PipeFormat::R8Uint
            | PipeFormat::R32G32B32A32Sint
            | PipeFormat::R16G16B16A16Sint
            | PipeFormat::R32G32Sint
            | PipeFormat::R8G8B8A8Sint
            | PipeFormat::R16G16Sint
            | PipeFormat::R32Sint
            | PipeFormat::R8G8Sint
            | PipeFormat::R16Sint
            | PipeFormat::R8Sint
    )
}

fn convert_clear_view_color_for_format(fmt: PipeFormat, rgba: [f32; 4]) -> [f32; 4] {
    match fmt {
        PipeFormat::R32G32B32A32Uint
        | PipeFormat::R16G16B16A16Uint
        | PipeFormat::R32G32Uint
        | PipeFormat::R10G10B10A2Uint
        | PipeFormat::R8G8B8A8Uint
        | PipeFormat::R16G16Uint
        | PipeFormat::R32Uint
        | PipeFormat::R8G8Uint
        | PipeFormat::R16Uint
        | PipeFormat::R8Uint => [
            f32::from_bits(rgba[0].max(0.0) as u32),
            f32::from_bits(rgba[1].max(0.0) as u32),
            f32::from_bits(rgba[2].max(0.0) as u32),
            f32::from_bits(rgba[3].max(0.0) as u32),
        ],
        PipeFormat::R32G32B32A32Sint
        | PipeFormat::R16G16B16A16Sint
        | PipeFormat::R32G32Sint
        | PipeFormat::R8G8B8A8Sint
        | PipeFormat::R16G16Sint
        | PipeFormat::R32Sint
        | PipeFormat::R8G8Sint
        | PipeFormat::R16Sint
        | PipeFormat::R8Sint => [
            f32::from_bits((rgba[0] as i32) as u32),
            f32::from_bits((rgba[1] as i32) as u32),
            f32::from_bits((rgba[2] as i32) as u32),
            f32::from_bits((rgba[3] as i32) as u32),
        ],
        _ => rgba,
    }
}

unsafe extern "system" fn umd_clear_view(
    h_dev: D3D10DDI_HDEVICE,
    view_type: UINT,
    h_view: PVOID,
    color: *const [f32; 4],
    rects: *const RECT,
    num_rects: UINT,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let raw_rgba = if color.is_null() {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        *color
    };
    let view_handle = read_handle_u32(h_view);
    let rgba = if view_type == D3D10DDI_HT_RENDERTARGETVIEW {
        if let Some(meta) = dev.rtv_metas.get(&view_handle) {
            convert_clear_view_color_for_format(meta.pipe_format, raw_rgba)
        } else {
            raw_rgba
        }
    } else {
        raw_rgba
    };

    let do_clear = |dev: &mut UmdDevice, respect_scissor: bool| match view_type {
        D3D10DDI_HT_RENDERTARGETVIEW => {
            clear_specific_rtv(dev, view_handle, rgba, respect_scissor);
        }
        D3D10DDI_HT_DEPTHSTENCILVIEW => {
            clear_specific_dsv(dev, view_handle, 1, raw_rgba[0], 0, respect_scissor);
        }
        _ => {}
    };

    if !rects.is_null() && num_rects > 0 {
        // Upstream `virglrenderer`'s `vrend_clear` (`VIRGL_CCMD_CLEAR`) unconditionally calls
        // `glDisable(GL_SCISSOR_TEST)`, which would wipe the entire XAML/Direct2D texture atlas!
        // Use `VIRGL_CCMD_CLEAR_SURFACE` (`vrend_clear_surface`, which explicitly enables
        // `GL_SCISSOR_TEST` on an auxiliary blit FBO without altering the bound framebuffer or
        // rasterizer state) — or `VIRGL_CCMD_CLEAR_TEXTURE` for integer RTV formats.
        if view_type == D3D10DDI_HT_RENDERTARGETVIEW && view_handle != 0 {
            let meta_opt = dev.rtv_metas.get(&view_handle).copied();
            let (tex_w, tex_h, host_res_id, is_int, level, first_layer, layers) =
                if let Some(meta) = meta_opt {
                    let (w, h, rid) = if !meta.res_ptr.is_null() {
                        let r = &*meta.res_ptr;
                        (
                            (r.width >> meta.level).max(1),
                            (r.height >> meta.level).max(1),
                            r.host_res_id,
                        )
                    } else {
                        (65535, 65535, 0)
                    };
                    (
                        w,
                        h,
                        rid,
                        is_integer_pipe_format(meta.pipe_format),
                        meta.level,
                        meta.first_layer as u32,
                        (meta.last_layer.saturating_sub(meta.first_layer) as u32)
                            .saturating_add(1)
                            .max(1),
                    )
                } else {
                    (65535, 65535, 0, false, 0, 0, 1)
                };
            let color_words = [
                rgba[0].to_bits(),
                rgba[1].to_bits(),
                rgba[2].to_bits(),
                rgba[3].to_bits(),
            ];
            let mut cleared_any = false;
            for i in 0..(num_rects as usize) {
                let r = &*rects.add(i);
                let x0 = r.left.clamp(0, tex_w as i32) as u32;
                let y0 = r.top.clamp(0, tex_h as i32) as u32;
                let x1 = r.right.clamp(0, tex_w as i32) as u32;
                let y1 = r.bottom.clamp(0, tex_h as i32) as u32;
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let rw = x1 - x0;
                let rh = y1 - y0;
                if is_int && host_res_id != 0 {
                    dev.encoder.clear_texture(
                        host_res_id,
                        level,
                        x0,
                        y0,
                        first_layer,
                        rw,
                        rh,
                        layers,
                        color_words,
                    );
                } else {
                    dev.encoder.clear_surface(
                        view_handle,
                        PipeClearFlags::COLOR0,
                        color_words,
                        x0,
                        y0,
                        rw,
                        rh,
                        false,
                    );
                }
                cleared_any = true;
            }
            if cleared_any {
                if let Some(meta) = meta_opt {
                    mark_resource_dirty_for_aperture(dev, meta.res_ptr);
                }
            }
        } else if view_type == D3D10DDI_HT_DEPTHSTENCILVIEW && view_handle != 0 {
            let (tex_w, tex_h) = if let Some(meta) = dev.dsv_metas.get(&view_handle) {
                if !meta.res_ptr.is_null() {
                    let r = &*meta.res_ptr;
                    (
                        (r.width >> meta.level).max(1),
                        (r.height >> meta.level).max(1),
                    )
                } else {
                    (65535, 65535)
                }
            } else {
                (65535, 65535)
            };
            let depth_bits = (raw_rgba[0] as f64).to_bits();
            let depth_words = [
                (depth_bits & 0xffff_ffff) as u32,
                (depth_bits >> 32) as u32,
                0,
                0,
            ];
            for i in 0..(num_rects as usize) {
                let r = &*rects.add(i);
                if r.right <= r.left || r.bottom <= r.top || r.right <= 0 || r.bottom <= 0 {
                    continue;
                }
                let x0 = r.left.clamp(0, tex_w as i32) as u32;
                let y0 = r.top.clamp(0, tex_h as i32) as u32;
                let x1 = r.right.clamp(0, tex_w as i32) as u32;
                let y1 = r.bottom.clamp(0, tex_h as i32) as u32;
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                dev.encoder.clear_surface(
                    view_handle,
                    PipeClearFlags::DEPTH,
                    depth_words,
                    x0,
                    y0,
                    x1 - x0,
                    y1 - y0,
                    false,
                );
            }
        }
    } else {
        do_clear(dev, false);
    }
}

unsafe extern "system" fn umd_check_msaa_levels_wddm1_3(
    h_dev: D3D10DDI_HDEVICE,
    format: UINT,
    sample_count: UINT,
    flags: UINT,
    p_levels: *mut UINT,
) {
    if !p_levels.is_null() {
        *p_levels = check_msaa_quality_levels(get_dev(h_dev).map(|d| &*d), format, sample_count, flags);
    }
}

unsafe extern "system" fn umd_set_marker(_h_dev: D3D10DDI_HDEVICE) {}

unsafe extern "system" fn umd_set_marker_mode(
    h_dev: D3D10DDI_HDEVICE,
    marker_type: UINT,
    _flags: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.marker_mode = marker_type;
    }
}

unsafe extern "system" fn umd_create_render_target_view_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW,
    h_rtv: D3D10DDI_HRENDERTARGETVIEW,
    h_rt_rtv: D3D10DDI_HRTRENDERTARGETVIEW,
) {
    if args.is_null() {
        return;
    }
    let a = &*args;
    let compat = D3D10DDIARG_CREATERENDERTARGETVIEW {
        hDrvResource: a.hDrvResource,
        Format: a.Format,
        ResourceDimension: a.ResourceDimension,
        Tex2D: D3D10DDIARG_TEX2D_RENDERTARGETVIEW {
            MipSlice: a.Tex2D.MipSlice,
            FirstArraySlice: a.Tex2D.FirstArraySlice,
            ArraySize: a.Tex2D.ArraySize,
        },
    };
    umd_create_render_target_view(h_dev, &compat, h_rtv, h_rt_rtv);
}

unsafe extern "system" fn umd_create_shader_resource_view_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3DWDDM2_0DDIARG_CREATESHADERRESOURCEVIEW,
    h_srv: D3D10DDI_HSHADERRESOURCEVIEW,
    h_rt_srv: D3D10DDI_HRTSHADERRESOURCEVIEW,
) {
    if args.is_null() {
        return;
    }
    let a = &*args;
    let compat = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
        hDrvResource: a.hDrvResource,
        Format: a.Format,
        ResourceDimension: a.ResourceDimension,
        Data: [a.Data[0], a.Data[1], a.Data[2], a.Data[3]],
    };
    umd_create_shader_resource_view(h_dev, &compat, h_srv, h_rt_srv);
}

unsafe extern "system" fn umd_create_uav_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3DWDDM2_0DDIARG_CREATEUNORDEREDACCESSVIEW,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
    h_rt_uav: D3D10DDI_HRTSHADERRESOURCEVIEW,
) {
    umd_create_uav(h_dev, args as PVOID, h_uav, h_rt_uav);
}

unsafe extern "system" fn umd_create_query_wddm2_0(
    h_dev: D3D10DDI_HDEVICE,
    args: *const D3DWDDM2_0DDIARG_CREATEQUERY,
    h_query: D3D10DDI_HQUERY,
    h_rt_query: D3D10DDI_HRTQUERY,
) {
    umd_create_query(h_dev, args as PVOID, h_query, h_rt_query);
}

unsafe extern "system" fn umd_set_hardware_protection(
    _h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
    protected: BOOL,
) {
    if let Some(res) = get_res(h_res) {
        res.hw_protected = protected != 0;
    }
}

unsafe extern "system" fn umd_set_hardware_protection_state(
    h_dev: D3D10DDI_HDEVICE,
    hw_protection_enable: BOOL,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.hw_protection_enabled = hw_protection_enable != 0;
    }
}

unsafe extern "system" fn umd_get_resource_layout(
    _h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
    subresource_count: UINT,
    p_km_alloc: *mut D3DKMT_HANDLE,
    p_layout: *mut UINT,
    p_mip_swizzle_transition: *mut UINT,
    p_subresource_layouts: *mut D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT,
) {
    let Some(res) = get_res(h_res) else {
        return;
    };
    if !p_km_alloc.is_null() {
        *p_km_alloc = res.km_alloc_handle;
    }
    if !p_layout.is_null() {
        *p_layout = 0; // D3DWDDM2_0DDI_TL_ROW_MAJOR
    }
    if !p_mip_swizzle_transition.is_null() {
        *p_mip_swizzle_transition = 0;
    }
    if !p_subresource_layouts.is_null() {
        for i in 0..(subresource_count as usize) {
            *p_subresource_layouts.add(i) = D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT {
                BaseOffset: (i as u64) * (res.depth_pitch as u64),
                RowByteOffset: 0,
                ColumnOffset: 0,
                DepthOffset: 0,
                RowPitch: res.row_pitch as u64,
                DepthPitch: res.depth_pitch as u64,
            };
        }
    }
}

unsafe extern "system" fn umd_retrieve_shader_comment(
    _h_dev: D3D10DDI_HDEVICE,
    _h_shader: D3D10DDI_HSHADER,
    p_buffer: *mut u16,
    p_char_count: *mut SIZE_T,
) -> HRESULT {
    if !p_char_count.is_null() {
        *p_char_count = 1;
    }
    if !p_buffer.is_null() {
        *p_buffer = 0;
    }
    S_OK
}

unsafe extern "system" fn umd_dispatch(
    h_dev: D3D10DDI_HDEVICE,
    x: UINT,
    y: UINT,
    z: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        if dev.active_shaders[PipeShaderType::Compute as usize] != 0 {
            dev.dispatch(x, y, z);
        }
    }
}

unsafe extern "system" fn umd_query_get_data(
    h_dev: D3D10DDI_HDEVICE,
    h_query: D3D10DDI_HQUERY,
    data: PVOID,
    data_size: UINT,
    flags: UINT,
) {
    let do_not_flush = (flags & D3D10_DDI_GET_DATA_DO_NOT_FLUSH) != 0;
    let handle = read_handle_u32(h_query.pDrvPrivate);
    let mut query_type = D3D10DDI_QUERY_EVENT;

    if let Some(dev) = get_dev(h_dev) {
        let (q_type, needs_flush, mut wait_fence) = dev
            .queries
            .get(&handle)
            .map(|q| (q.query_type, q.needs_flush, q.submitted_fence))
            .unwrap_or((D3D10DDI_QUERY_EVENT, !dev.encoder.is_empty(), dev.last_submitted_fence));
        query_type = q_type;

        if needs_flush {
            if do_not_flush {
                dev.set_error(DXGI_DDI_ERR_WASSTILLDRAWING);
                return;
            }
            if let Ok(f) = dev.flush() {
                wait_fence = f;
            }
        }

        if dev.ctx_id != 0 && wait_fence != 0 {
            match escape_poll_fence(dev.transport.as_mut(), wait_fence) {
                Ok((false, _)) => {
                    dev.set_error(DXGI_DDI_ERR_WASSTILLDRAWING);
                    return;
                }
                Ok((true, _)) => {
                    if let Some(q) = dev.queries.get_mut(&handle) {
                        q.submitted_fence = 0;
                        q.needs_flush = false;
                    }
                }
                Err(_) => {
                    if let Some(q) = dev.queries.get_mut(&handle) {
                        q.submitted_fence = 0;
                        q.needs_flush = false;
                    }
                }
            }
        }
    }

    if !data.is_null() && data_size > 0 {
        core::ptr::write_bytes(data as *mut u8, 0, data_size as usize);
        match query_type {
            D3D10DDI_QUERY_EVENT | D3D10DDI_QUERY_OCCLUSIONPREDICATE if data_size >= 4 => {
                *(data as *mut u32) = 1;
            }
            D3D10DDI_QUERY_OCCLUSION if data_size >= 8 => {
                *(data as *mut u64) = 1;
            }
            D3D10DDI_QUERY_TIMESTAMPDISJOINT if data_size >= 12 => {
                *(data as *mut u64) = 1_000_000_000; // 1 GHz frequency, Disjoint = FALSE (0)
            }
            D3D10DDI_QUERY_TIMESTAMP if data_size >= 8 => {
                *(data as *mut u64) = 1;
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn umd_retrieve_sub_object(
    _h_dev: D3D10DDI_HDEVICE,
    _sub_device_id: UINT,
    _param_size: SIZE_T,
    _p_params: PVOID,
    _pp_sub_device: *mut PVOID,
    _pp_sub_device_funcs: *mut PVOID,
) -> HRESULT {
    E_NOINTERFACE
}

unsafe extern "system" fn umd_noop_zero() -> usize {
    0
}

pub(crate) use crate::format_caps::{compute_format_support_caps, compute_msaa_quality_levels};

unsafe extern "system" fn umd_check_format_support(
    h_dev: D3D10DDI_HDEVICE,
    format: UINT,
    p_caps: *mut UINT,
) {
    if p_caps.is_null() {
        return;
    }
    let dev = get_dev(h_dev);
    let iface = dev.as_ref().map(|d| d.interface_version).unwrap_or(0);
    let is_11_1 = iface >= D3D11_1_DDI_INTERFACE_VERSION;
    let is_wddm2 = iface >= D3DWDDM2_0_DDI_INTERFACE_VERSION;
    let host_max_samples = dev.as_ref().map(|d| d.host_max_samples).unwrap_or(4);
    *p_caps = compute_format_support_caps(format, is_11_1, is_wddm2, host_max_samples);
}

fn check_msaa_quality_levels(
    dev: Option<&UmdDevice>,
    format: UINT,
    sample_count: UINT,
    flags: UINT,
) -> UINT {
    let max_samples = dev.map(|d| d.host_max_samples).unwrap_or(4);
    compute_msaa_quality_levels(format, sample_count, flags, max_samples)
}

unsafe extern "system" fn umd_check_msaa_levels(
    h_dev: D3D10DDI_HDEVICE,
    format: UINT,
    sample_count: UINT,
    p_levels: *mut UINT,
) {
    if !p_levels.is_null() {
        *p_levels = check_msaa_quality_levels(get_dev(h_dev).map(|d| &*d), format, sample_count, 0);
    }
}

unsafe extern "system" fn umd_destroy_device(h_dev: D3D10DDI_HDEVICE) {
    if !h_dev.pDrvPrivate.is_null() {
        let slot = h_dev.pDrvPrivate as *mut *mut UmdDevice;
        if !(*slot).is_null() {
            let _ = Box::from_raw(*slot);
            *slot = core::ptr::null_mut();
        }
    }
}

/// Helper exposing default VirGL bind flags for 2D render targets.
pub const fn default_render_target_bind_flags() -> u32 {
    PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::DISPLAY_TARGET
}

#[cfg(test)]
mod virgl_regression_tests {
    use super::*;
    use virtio_gpu_proto::virgl::VirglCmd;

    struct MockEscapeTransport;

    impl EscapeTransport for MockEscapeTransport {
        fn escape(&mut self, data: &mut [u8]) -> Result<(), viogpu_abi::ViogpuStatus> {
            if data.len() >= size_of::<viogpu_abi::ViogpuEscapeCreateContext>() {
                let hdr = unsafe {
                    core::ptr::read_unaligned(data.as_ptr() as *const viogpu_abi::ViogpuEscapeHeader)
                };
                if hdr.opcode == viogpu_abi::ViogpuEscapeOpcode::CreateContext as u32 {
                    let mut req = unsafe {
                        core::ptr::read_unaligned(
                            data.as_ptr() as *const viogpu_abi::ViogpuEscapeCreateContext
                        )
                    };
                    req.out_ctx_id = 1;
                    unsafe {
                        core::ptr::write_unaligned(
                            data.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeCreateContext,
                            req,
                        );
                    }
                }
            }
            Ok(())
        }
    }

    #[test]
    fn set_render_targets_trims_trailing_null_handles() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        dev.encoder.clear_buffer();

        // D3D11 `OMSetRenderTargets(1, [NULL], NULL)` must encode nr_cbufs=0 (never [0]).
        dev.set_render_targets(&[0], 0);
        assert!(dev.active_rtv_handles.is_empty());
        let dwords = dev.encoder.as_dwords();
        assert_eq!(dwords.len(), 3);
        assert_eq!(dwords[1], 0); // nr_cbufs == 0
        assert_eq!(dwords[2], 0); // zsurf == 0

        dev.encoder.clear_buffer();
        dev.set_render_targets(&[11, 0, 0], 0);
        assert_eq!(dev.active_rtv_handles, vec![11]);
        let dwords = dev.encoder.as_dwords();
        assert_eq!(dwords.len(), 4);
        assert_eq!(dwords[1], 1); // nr_cbufs == 1
        assert_eq!(dwords[3], 11);
    }

    #[test]
    fn buffer_bind_flags_emit_single_valid_virgl_flag() {
        let combo = D3D10_DDI_BIND_VERTEX_BUFFER | D3D10_DDI_BIND_INDEX_BUFFER;
        let mapped = map_d3d11_bind_flags(combo, D3D10DDIRESOURCE_BUFFER);
        assert_eq!(mapped.count_ones(), 1);
        assert_eq!(mapped, PipeBindFlags::INDEX_BUFFER);

        let vb_cb = D3D10_DDI_BIND_VERTEX_BUFFER | D3D10_DDI_BIND_CONSTANT_BUFFER;
        let mapped2 = map_d3d11_bind_flags(vb_cb, D3D11DDIRESOURCE_BUFFEREX);
        assert_eq!(mapped2.count_ones(), 1);
        assert_eq!(mapped2, PipeBindFlags::CONSTANT_BUFFER);
    }

    #[test]
    fn draw_indexed_offsets_index_buffer_for_start_index() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        dev.bound_ib_res = 42;
        dev.current_index_size = 2;
        dev.bound_ib_base_offset = 16;
        dev.bound_ib_effective_offset = 16;
        dev.encoder.clear_buffer();

        dev.draw_indexed(6, 12, 0);
        assert_eq!(dev.bound_ib_effective_offset, 16 + 12 * 2);
        let dwords = dev.encoder.as_dwords();
        // First packet must be SET_INDEX_BUFFER (cmd=11, len=3) with offset=40.
        assert_eq!(dwords[0] & 0xff, VirglCmd::SetIndexBuffer as u32);
        assert_eq!(dwords[1], 42);
        assert_eq!(dwords[2], 2);
        assert_eq!(dwords[3], 40);
    }

    #[test]
    fn sampler_wrap_and_dual_source_blend_mapping() {
        assert_eq!(map_d3d_tex_wrap(5), PipeTexWrap::ClampToEdge);
        assert_eq!(map_d3d_blend_factor(16), PipeBlendFactor::Src1Color);
        assert_eq!(map_d3d_blend_factor(17), PipeBlendFactor::InvSrc1Color);
        assert_eq!(map_d3d_blend_factor(18), PipeBlendFactor::Src1Alpha);
        assert_eq!(map_d3d_blend_factor(19), PipeBlendFactor::InvSrc1Alpha);
    }

    #[test]
    fn dxgi_sint_unorm_snorm_formats_map_to_exact_virgl_pipe_formats() {
        // Direct2D/DirectWrite vertex layouts rely on DXGI_FORMAT_R16G16_SINT (38) -> PIPE_FORMAT 190.
        assert_eq!(DxgiFormat::from_u32(38), DxgiFormat::R16G16Sint);
        assert_eq!(DxgiFormat::R16G16Sint.to_pipe_format(), PipeFormat::R16G16Sint);
        assert_eq!(PipeFormat::R16G16Sint as u32, 190);
        assert_eq!(PipeFormat::R16G16Sint.bytes_per_pixel(), 4);
        assert_eq!(DxgiFormat::from_u32(56).to_pipe_format(), PipeFormat::R16Unorm);
        assert_eq!(DxgiFormat::from_u32(35).to_pipe_format(), PipeFormat::R16G16Unorm);
        assert_eq!(DxgiFormat::from_u32(11).to_pipe_format(), PipeFormat::R16G16B16A16Unorm);
        assert_eq!(DxgiFormat::from_u32(63).to_pipe_format(), PipeFormat::R8Snorm);
        assert_eq!(DxgiFormat::from_u32(31).to_pipe_format(), PipeFormat::R8G8B8A8Snorm);
        assert_eq!(DxgiFormat::from_u32(25).to_pipe_format(), PipeFormat::R10G10B10A2Uint);
    }

    #[test]
    fn patch_list_topology_encodes_14_dword_tess_draw_vbo() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        // D3D11_PRIMITIVE_TOPOLOGY_5_CONTROL_POINT_PATCHLIST = 37
        dev.set_topology(37);
        assert_eq!(dev.current_topology, PipePrimType::Patches);
        assert_eq!(dev.current_vertices_per_patch, 5);
        dev.encoder.clear_buffer();
        dev.draw(15, 0);
        let dwords = dev.encoder.as_dwords();
        assert_eq!(dwords.len(), 15); // 1 header + 14 payload (VIRGL_DRAW_VBO_SIZE_TESS)
        assert_eq!((dwords[0] >> 16) & 0xffff, 14);
        assert_eq!(dwords[3], PipePrimType::Patches as u32);
        assert_eq!(dwords[13], 5); // vertices_per_patch
        assert_eq!(dwords[14], 0); // drawid
    }

    #[test]
    fn instanced_input_layout_remaps_vbo_slots_for_virglrenderer_divisor_bug() {
        // Reproduce Direct2D's 9-element large-glyph InputLayout:
        // v0..v2: per-vertex in D3D slot 0 (divisor 0)
        // v3..v8: per-instance in D3D slot 1 (divisor 1)
        let mut elems = [VirglVertexElement {
            src_offset: 0,
            instance_divisor: 0,
            vertex_buffer_index: 0,
            src_format: PipeFormat::R8Uint,
        }; 9];
        for (i, el) in elems.iter_mut().enumerate() {
            if i >= 3 {
                el.vertex_buffer_index = 1;
                el.instance_divisor = 1;
                el.src_format = PipeFormat::R32Uint;
            }
        }
        let populated = [true; 9];
        let meta = build_input_layout_vbo_remap(&mut elems, &populated);
        assert!(meta.needs_vbo_remap);
        assert_eq!(meta.host_vbo_count, 4);
        assert_eq!(meta.host_to_d3d_slot[0], 0);
        assert_eq!(meta.host_to_d3d_slot[1], 0xFF);
        assert_eq!(meta.host_to_d3d_slot[2], 0xFF);
        assert_eq!(meta.host_to_d3d_slot[3], 1);
        for el in &elems[0..3] {
            assert_eq!(el.vertex_buffer_index, 0);
            assert_eq!(el.instance_divisor, 0);
        }
        for el in &elems[3..9] {
            assert_eq!(el.vertex_buffer_index, 3);
            assert_eq!(el.instance_divisor, 1);
        }

        // Verify UmdDevice::draw_indexed_instanced emits VBO slot 0 = VB0 and slot 3 = VB1.
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        let layout_handle = dev.create_input_layout(&elems);
        dev.input_layouts.insert(layout_handle, meta);
        dev.bound_input_layout = layout_handle;
        dev.bound_vbs[0] = VirglVertexBuffer {
            stride: 3,
            offset: 0,
            res_handle: 101,
        };
        dev.bound_vbs[1] = VirglVertexBuffer {
            stride: 24,
            offset: 48,
            res_handle: 202,
        };
        dev.bound_vb_count = 2;
        dev.vbs_dirty = true;
        dev.encoder.clear_buffer();

        dev.draw_indexed_instanced(120, 1, 0, 0, 0);
        assert_eq!(dev.emitted_vb_count, 4);
        assert_eq!(dev.emitted_vbs[0].res_handle, 101);
        assert_eq!(dev.emitted_vbs[1].res_handle, 0);
        assert_eq!(dev.emitted_vbs[2].res_handle, 0);
        assert_eq!(dev.emitted_vbs[3].res_handle, 202);
        assert_eq!(dev.emitted_vbs[3].stride, 24);
        assert_eq!(dev.emitted_vbs[3].offset, 48);
    }

    #[test]
    fn r1_unorm_expansion_packs_msb_first_bits_to_r8() {
        let src = [0b1010_0101u8, 0b1100_0011u8];
        let mut out = Vec::new();
        unsafe {
            expand_r1_rows_to_r8(src.as_ptr(), 1, 0, 8, 2, &mut out);
        }
        assert_eq!(
            out,
            vec![
                0xFF, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF,
                0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
            ]
        );
    }

    #[test]
    fn sync_rasterizer_clip_planes_synthesizes_s3_clip_enable_and_restores_base() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        let vs_clip = 50u32;
        let vs_plain = 51u32;
        dev.shader_clip_masks.insert(vs_clip, 0x05); // planes 0 and 2
        dev.active_shaders[0] = vs_clip;
        dev.encoder.clear_buffer();

        dev.draw(3, 0);
        assert_ne!(dev.emitted_rs_handle, dev.default_rs_handle);
        assert_eq!(dev.rs_clip_variants.len(), 1);
        let dwords = dev.encoder.as_dwords();
        // First packet must be CREATE_OBJECT(Rasterizer, len=9) with s3 = 0x05 << 24 at offset 5.
        assert_eq!(dwords[0] & 0xff, VirglCmd::CreateObject as u32);
        assert_eq!((dwords[0] >> 8) & 0xff, VirglObjectType::Rasterizer as u32);
        assert_eq!(dwords[5], 0x05u32 << 24);

        // Switching back to a plain VS must rebind `default_rs_handle` (clip_plane_enable = 0).
        dev.active_shaders[0] = vs_plain;
        dev.encoder.clear_buffer();
        dev.draw(3, 0);
        assert_eq!(dev.emitted_rs_handle, dev.default_rs_handle);
    }

    #[test]
    fn mirror_buffer_tbo_aliases_clips_updates_to_sliced_offset_zero_alias() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        let res = UmdResource {
            host_res_id: 42,
            h_rt_res: core::ptr::null_mut(),
            km_alloc_handle: 0,
            km_resource_handle: 0,
            kmd_owns_host_res: false,
            gpu_va: 0,
            gpu_va_size: 0,
            is_resident: false,
            hw_protected: false,
            is_scanout_primary: false,
            is_present: false,
            is_shared: false,
            is_opened: false,
            needs_aperture_sync: false,
            is_dedicated_vram: false,
            is_cpu_mappable: true,
            aperture_synced_once: false,
            dirty_aperture_full: false,
            dirty_aperture_box: None,
            has_downloaded_once: false,
            dirty_read_full: false,
            dirty_read_box: None,
            dimension: D3D10DDIRESOURCE_BUFFER,
            target: PipeTextureTarget::Buffer,
            raw_dxgi_format: 0,
            dxgi_format: DxgiFormat::Unknown,
            pipe_format: PipeFormat::R8Unorm,
            width: 1024,
            height: 1,
            depth: 1,
            mip_levels: 1,
            array_size: 1,
            nr_samples: 0,
            num_rows: 1,
            row_pitch: 1024,
            depth_pitch: 1024,
            byte_size: 1024,
            shadow: ShadowBuffer::new(),
            mapped_for_write: false,
            mapped_subresource: 0,
            subres_shadow: Vec::new(),
            subres_row_pitch: 0,
            subres_depth_pitch: 0,
            subres_mip_w: 0,
            subres_mip_h: 0,
            uploaded_snapshot: Vec::new(),
            byte_stride: 0,
            primary_tbo_key: None,
            tbo_alias_res: vec![TboAlias {
                key: (PipeFormat::R8Uint, 3, 102),
                host_res_id: 99,
                src_byte_offset: 3,
                byte_len: 100,
                ref_count: 1,
            }],
        };

        // Non-overlapping update [200..250) must emit no copy.
        dev.encoder.clear_buffer();
        mirror_buffer_tbo_aliases(&mut dev, &res, 200, 50);
        assert!(dev.encoder.is_empty());

        // Partially overlapping update [0..10) intersects alias [3..103) at [3..10) -> dst_x = 0, src_x = 3, width = 7.
        mirror_buffer_tbo_aliases(&mut dev, &res, 0, 10);
        let dwords = dev.encoder.as_dwords();
        assert_eq!(dwords[0] & 0xff, VirglCmd::ResourceCopyRegion as u32);
        assert_eq!(dwords[1], 99); // dst_res = alias
        assert_eq!(dwords[3], 0);  // dst_x = ov_start(3) - alias_off(3) = 0
        assert_eq!(dwords[6], 42); // src_res = primary buffer
        assert_eq!(dwords[8], 3);  // src_x = ov_start = 3
        assert_eq!(dwords[11], 7); // width = 10 - 3 = 7
    }

    #[test]
    fn query_get_data_respects_do_not_flush_and_nonblocking_poll_fence() {
        use std::sync::{
            atomic::{AtomicI32, AtomicU64, Ordering},
            Arc,
        };

        struct FenceMockTransport {
            next_fence: AtomicU64,
            completed_fence: Arc<AtomicU64>,
            submits: Arc<AtomicU64>,
        }

        impl EscapeTransport for FenceMockTransport {
            fn escape(&mut self, data: &mut [u8]) -> Result<(), viogpu_abi::ViogpuStatus> {
                use viogpu_abi::*;
                let hdr = unsafe { core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader) };
                match hdr.validate()? {
                    ViogpuEscapeOpcode::CreateContext => {
                        let mut r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeCreateContext)
                        };
                        r.out_ctx_id = 1;
                        r.header.status = ViogpuStatus::Ok as i32;
                        unsafe {
                            core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeCreateContext, r);
                        }
                    }
                    ViogpuEscapeOpcode::Submit3d => {
                        let f = self.next_fence.fetch_add(1, Ordering::AcqRel);
                        self.submits.fetch_add(1, Ordering::AcqRel);
                        let mut r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeSubmit3d)
                        };
                        r.out_fence_id = f;
                        r.header.status = ViogpuStatus::Ok as i32;
                        unsafe {
                            core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeSubmit3d, r);
                        }
                    }
                    ViogpuEscapeOpcode::PollFence => {
                        let mut r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeFence)
                        };
                        let done = self.completed_fence.load(Ordering::Acquire);
                        r.last_completed_fence = done;
                        r.signaled = u32::from(done >= r.fence_id);
                        r.header.status = ViogpuStatus::Ok as i32;
                        unsafe {
                            core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeFence, r);
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
        }

        static LAST_ERR: AtomicI32 = AtomicI32::new(0);
        unsafe extern "system" fn capture_err(_h: D3D10DDI_HRTCORELAYER, hr: HRESULT) {
            LAST_ERR.store(hr, Ordering::SeqCst);
        }

        let completed = Arc::new(AtomicU64::new(0));
        let submits = Arc::new(AtomicU64::new(0));
        let mut dev = Box::new(
            UmdDevice::new(Box::new(FenceMockTransport {
                next_fence: AtomicU64::new(1),
                completed_fence: completed.clone(),
                submits: submits.clone(),
            }))
            .unwrap(),
        );
        dev.h_rt_core_layer = D3D10DDI_HRTCORELAYER {
            handle: 1usize as HANDLE,
        };
        dev.pfn_set_error_cb = Some(capture_err);

        let mut dev_ptr: *mut UmdDevice = Box::into_raw(dev);
        let h_dev = D3D10DDI_HDEVICE {
            pDrvPrivate: (&mut dev_ptr as *mut *mut UmdDevice) as PVOID,
        };
        let mut q_priv = 0u32;
        let h_q = D3D10DDI_HQUERY {
            pDrvPrivate: (&mut q_priv as *mut u32) as PVOID,
        };
        let q_args = D3D10DDIARG_CREATEQUERY {
            Query: D3D10DDI_QUERY_EVENT,
            MiscFlags: 0,
        };

        unsafe {
            umd_create_query(
                h_dev,
                (&q_args as *const D3D10DDIARG_CREATEQUERY) as PVOID,
                h_q,
                D3D10DDI_HRTQUERY {
                    handle: core::ptr::null_mut(),
                },
            );
            // Queue a draw (unflushed encoder) and end the event query.
            (*dev_ptr).draw(3, 0);
            umd_query_end(h_dev, h_q);
            let submits_before = submits.load(Ordering::Acquire);

            // 1. DO_NOT_FLUSH while still in encoder: MUST NOT flush and MUST report WASSTILLDRAWING.
            LAST_ERR.store(0, Ordering::SeqCst);
            let mut val: u32 = 0xDEAD_BEEF;
            umd_query_get_data(
                h_dev,
                h_q,
                (&mut val as *mut u32) as PVOID,
                4,
                D3D10_DDI_GET_DATA_DO_NOT_FLUSH,
            );
            assert_eq!(submits.load(Ordering::Acquire), submits_before);
            assert_eq!(LAST_ERR.load(Ordering::SeqCst), DXGI_DDI_ERR_WASSTILLDRAWING);
            assert_eq!(val, 0xDEAD_BEEF, "pData must remain untouched while pending");

            // 2. Without DO_NOT_FLUSH: flushes once, polls fence (still incomplete -> WASSTILLDRAWING).
            LAST_ERR.store(0, Ordering::SeqCst);
            umd_query_get_data(h_dev, h_q, (&mut val as *mut u32) as PVOID, 4, 0);
            assert_eq!(submits.load(Ordering::Acquire), submits_before + 1);
            assert_eq!(LAST_ERR.load(Ordering::SeqCst), DXGI_DDI_ERR_WASSTILLDRAWING);

            // 3. Once GPU completes the fence, QueryGetData writes 1 and does NOT call SetErrorCb.
            completed.store(100, Ordering::Release);
            LAST_ERR.store(0, Ordering::SeqCst);
            umd_query_get_data(
                h_dev,
                h_q,
                (&mut val as *mut u32) as PVOID,
                4,
                D3D10_DDI_GET_DATA_DO_NOT_FLUSH,
            );
            assert_eq!(LAST_ERR.load(Ordering::SeqCst), 0);
            assert_eq!(val, 1);

            umd_destroy_query(h_dev, h_q);
            drop(Box::from_raw(dev_ptr));
        }
    }

    #[test]
    fn tbo_alias_is_refcounted_and_destroyed_when_last_srv_destroyed() {
        use std::sync::{
            atomic::{AtomicU32, Ordering},
            Arc, Mutex,
        };

        struct TrackingTransport {
            next_res: AtomicU32,
            destroyed: Arc<Mutex<Vec<u32>>>,
        }

        impl EscapeTransport for TrackingTransport {
            fn escape(&mut self, data: &mut [u8]) -> Result<(), viogpu_abi::ViogpuStatus> {
                use viogpu_abi::*;
                let hdr = unsafe { core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader) };
                match hdr.validate()? {
                    ViogpuEscapeOpcode::CreateContext => {
                        let mut r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeCreateContext)
                        };
                        r.out_ctx_id = 1;
                        r.header.status = ViogpuStatus::Ok as i32;
                        unsafe {
                            core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeCreateContext, r);
                        }
                    }
                    ViogpuEscapeOpcode::CreateResource3d => {
                        let id = self.next_res.fetch_add(1, Ordering::AcqRel);
                        let mut r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeCreateResource3d)
                        };
                        r.out_res_id = id;
                        r.header.status = ViogpuStatus::Ok as i32;
                        unsafe {
                            core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d, r);
                        }
                    }
                    ViogpuEscapeOpcode::DestroyResource => {
                        let r = unsafe {
                            core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeResourceOp)
                        };
                        self.destroyed.lock().unwrap().push(r.res_id);
                    }
                    _ => {}
                }
                Ok(())
            }
        }

        let destroyed = Arc::new(Mutex::new(Vec::new()));
        let dev = Box::new(
            UmdDevice::new(Box::new(TrackingTransport {
                next_res: AtomicU32::new(10),
                destroyed: destroyed.clone(),
            }))
            .unwrap(),
        );
        let mut dev_ptr = Box::into_raw(dev);
        let h_dev = D3D10DDI_HDEVICE {
            pDrvPrivate: (&mut dev_ptr as *mut *mut UmdDevice) as PVOID,
        };
        let mip = D3D10DDI_MIPINFO {
            TexelWidth: 256,
            TexelHeight: 1,
            TexelDepth: 1,
            PhysicalWidth: 256,
            PhysicalHeight: 1,
            PhysicalDepth: 1,
        };
        let mut desc: D3D11DDIARG_CREATERESOURCE = unsafe { core::mem::zeroed() };
        desc.pMipInfoList = &mip;
        desc.ResourceDimension = D3D10DDIRESOURCE_BUFFER;
        desc.BindFlags = D3D10_DDI_BIND_SHADER_RESOURCE;
        desc.MipLevels = 1;
        desc.ArraySize = 1;

        let mut res_priv: *mut UmdResource = core::ptr::null_mut();
        let h_res = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut res_priv as *mut *mut UmdResource) as PVOID,
        };
        unsafe {
            umd_create_resource(
                h_dev,
                &desc,
                h_res,
                D3D10DDI_HRTRESOURCE {
                    handle: core::ptr::null_mut(),
                },
            );
            // Create two identical unaligned FirstElement=3 R8_UINT SRVs sharing one TboAlias.
            let srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
                hDrvResource: h_res,
                Format: 62, // DXGI_FORMAT_R8_UINT
                ResourceDimension: D3D10DDIRESOURCE_BUFFER,
                Data: [3, 64, 0, 0],
            };
            let mut s1 = 0u32;
            let mut s2 = 0u32;
            let h_s1 = D3D10DDI_HSHADERRESOURCEVIEW {
                pDrvPrivate: (&mut s1 as *mut u32) as PVOID,
            };
            let h_s2 = D3D10DDI_HSHADERRESOURCEVIEW {
                pDrvPrivate: (&mut s2 as *mut u32) as PVOID,
            };
            umd_create_shader_resource_view(
                h_dev,
                &srv_desc,
                h_s1,
                D3D10DDI_HRTSHADERRESOURCEVIEW {
                    handle: core::ptr::null_mut(),
                },
            );
            umd_create_shader_resource_view(
                h_dev,
                &srv_desc,
                h_s2,
                D3D10DDI_HRTSHADERRESOURCEVIEW {
                    handle: core::ptr::null_mut(),
                },
            );
            assert_eq!((&(*res_priv).tbo_alias_res).len(), 1);
            assert_eq!((&(*res_priv).tbo_alias_res)[0].ref_count, 2);
            let alias_id = (&(*res_priv).tbo_alias_res)[0].host_res_id;

            // Destroying the first SRV drops refcount to 1 and keeps the alias alive.
            umd_destroy_shader_resource_view(h_dev, h_s1);
            assert_eq!((&(*res_priv).tbo_alias_res).len(), 1);
            assert_eq!((&(*res_priv).tbo_alias_res)[0].ref_count, 1);
            assert!(!destroyed.lock().unwrap().contains(&alias_id));

            // Destroying the second SRV frees and removes the alias immediately.
            umd_destroy_shader_resource_view(h_dev, h_s2);
            assert!((&(*res_priv).tbo_alias_res).is_empty());
            assert!(destroyed.lock().unwrap().contains(&alias_id));

            umd_destroy_resource(h_dev, h_res);
            drop(Box::from_raw(dev_ptr));
        }
    }

    #[test]
    fn msaa_format_support_and_quality_levels_advertise_mandatory_fl11_msaa() {
        let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
        dev.interface_version = D3DWDDM2_0_DDI_INTERFACE_VERSION;
        dev.host_max_samples = 8;
        let mut dev_ptr = Box::into_raw(Box::new(dev));
        let h_dev = D3D10DDI_HDEVICE {
            pDrvPrivate: (&mut dev_ptr as *mut *mut UmdDevice) as PVOID,
        };
        unsafe {
            // Color formats advertise MULTISAMPLE_RENDERTARGET & MULTISAMPLE_LOAD; pure depth
            // formats advertise MULTISAMPLE_RENDERTARGET (their SRV-only views advertise LOAD).
            for &(fmt, expect_load) in &[
                (DxgiFormat::B8G8R8A8Unorm as u32, true),
                (DxgiFormat::R8G8B8A8Unorm as u32, true),
                (DxgiFormat::R8Unorm as u32, true),
                (DxgiFormat::D24UnormS8Uint as u32, false),
                (DxgiFormat::D32Float as u32, false),
            ] {
                let mut caps = 0u32;
                umd_check_format_support(h_dev, fmt, &mut caps);
                assert_ne!(
                    caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET,
                    0,
                    "fmt={fmt} missing MULTISAMPLE_RENDERTARGET"
                );
                assert_eq!(
                    (caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_LOAD) != 0,
                    expect_load,
                    "fmt={fmt} unexpected MULTISAMPLE_LOAD"
                );
                for &sc in &[1u32, 2, 4, 8] {
                    let mut lvls = 0u32;
                    umd_check_msaa_levels_wddm1_3(h_dev, fmt, sc, 0, &mut lvls);
                    assert_eq!(lvls, 1, "fmt={fmt} sample_count={sc} must be supported");
                }
                // Non-power-of-two, above host_max_samples, and tiled flag must return 0.
                for &(sc, flags) in &[(0u32, 0u32), (3, 0), (16, 0), (4, 1)] {
                    let mut lvls = 99u32;
                    umd_check_msaa_levels_wddm1_3(h_dev, fmt, sc, flags, &mut lvls);
                    assert_eq!(lvls, 0, "fmt={fmt} sc={sc} flags={flags} must return 0");
                }
            }

            // BGRA8_UNORM exposes typed UAV writes/reads on WDDM 2.0 matching WARP.
            let mut bgra_caps = 0u32;
            umd_check_format_support(h_dev, DxgiFormat::B8G8R8A8Unorm as u32, &mut bgra_caps);
            assert_ne!(bgra_caps & D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES, 0);
            assert_ne!(bgra_caps & D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS, 0);

            // Depth/stencil SRV-only views (21, 22, 46, 47) MUST NOT set MULTISAMPLE_RENDERTARGET
            // and MUST report 0 MSAA quality levels for sample_count >= 2 (otherwise `d3d11.dll`
            // rejects `D3D11CreateDevice` with `DXGI_ERROR_DRIVER_INTERNAL_ERROR` 0x887A0020).
            for &srv_only in &[21u32, 22, 46, 47, 89] {
                let mut caps = 0u32;
                umd_check_format_support(h_dev, srv_only, &mut caps);
                assert_eq!(
                    caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET,
                    0,
                    "SRV-only format {srv_only} must NOT claim MULTISAMPLE_RENDERTARGET"
                );
                for sc in 2..=31u32 {
                    let mut lvls = 99u32;
                    umd_check_msaa_levels_wddm1_3(h_dev, srv_only, sc, 0, &mut lvls);
                    assert_eq!(lvls, 0, "SRV-only format {srv_only} sc={sc} must be 0");
                }
            }

            drop(Box::from_raw(dev_ptr));
        }
    }

    #[test]
    fn d3d11_typeless_family_msaa_consistency_matches_windows_runtime() {
        // Exact mirror of Windows 11 `d3d11.dll!CDevice::Init` typeless-family MSAA validator:
        // `(typeless_parent, parent_compressed_no_msaa, allowed_children, forbidden_children)`.
        const FAMILIES: &[(u32, bool, &[u32], &[u32])] = &[
            (1, false, &[2, 3, 4], &[]),
            (5, false, &[6, 7, 8], &[]),
            (9, false, &[10, 11, 12, 13, 14], &[]),
            (15, false, &[16, 17, 18], &[]),
            (19, false, &[20], &[21, 22]),
            (23, false, &[24, 25], &[89]),
            (27, false, &[28, 29, 30, 31, 32], &[]),
            (33, false, &[34, 35, 36, 37, 38], &[]),
            (39, false, &[40, 41, 42, 43], &[]),
            (44, false, &[45], &[46, 47]),
            (48, false, &[49, 50, 51, 52], &[]),
            (53, false, &[54, 55, 56, 57, 58, 59], &[]),
            (60, false, &[61, 62, 63, 64], &[]),
            (70, true, &[], &[71, 72]),
            (73, true, &[], &[74, 75]),
            (76, true, &[], &[77, 78]),
            (79, true, &[], &[80, 81]),
            (82, true, &[], &[83, 84]),
            (90, false, &[87, 91], &[]),
            (92, false, &[88, 93], &[]),
            (94, true, &[], &[95, 96]),
            (97, true, &[], &[98, 99]),
        ];

        for &max_samples in &[1u32, 2, 4, 8] {
            let mut dev = UmdDevice::new(Box::new(MockEscapeTransport)).unwrap();
            dev.interface_version = D3DWDDM2_0_DDI_INTERFACE_VERSION;
            dev.host_max_samples = max_samples;
            let mut dev_ptr = Box::into_raw(Box::new(dev));
            let h_dev = D3D10DDI_HDEVICE {
                pDrvPrivate: (&mut dev_ptr as *mut *mut UmdDevice) as PVOID,
            };
            unsafe {
                for &(parent, compressed, allowed_children, forbidden_children) in FAMILIES {
                    let mut parent_caps = 0u32;
                    umd_check_format_support(h_dev, parent, &mut parent_caps);
                    if compressed {
                        assert_eq!(
                            parent_caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET,
                            0,
                            "max_s={max_samples} compressed parent {parent} must not set MSAA_RT"
                        );
                    }
                    let mut parent_q = [0u32; 32];
                    for sc in 2..32u32 {
                        umd_check_msaa_levels_wddm1_3(h_dev, parent, sc, 0, &mut parent_q[sc as usize]);
                    }

                    // All forbidden children must have MSAA_RT == 0 and quality == 0 for sc=2..31.
                    for &child in forbidden_children {
                        let mut c_caps = 0u32;
                        umd_check_format_support(h_dev, child, &mut c_caps);
                        assert_eq!(
                            c_caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET,
                            0,
                            "max_s={max_samples} forbidden child {child} of {parent} set MSAA_RT"
                        );
                        for sc in 2..32u32 {
                            let mut cq = 99u32;
                            umd_check_msaa_levels_wddm1_3(h_dev, child, sc, 0, &mut cq);
                            assert_eq!(
                                cq, 0,
                                "max_s={max_samples} forbidden child {child} sc={sc} != 0"
                            );
                        }
                    }

                    // All allowed children in a family must agree on MSAA_RT, and match parent_q
                    // when MSAA_RT != 0 (or be 0 when MSAA_RT == 0).
                    let mut family_msaa: Option<bool> = None;
                    for &child in allowed_children {
                        let mut c_caps = 0u32;
                        umd_check_format_support(h_dev, child, &mut c_caps);
                        let has_msaa =
                            (c_caps & D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET) != 0;
                        if let Some(prev) = family_msaa {
                            assert_eq!(
                                has_msaa, prev,
                                "max_s={max_samples} sibling child {child} of {parent} disagrees on MSAA_RT"
                            );
                        } else {
                            family_msaa = Some(has_msaa);
                        }
                        for sc in 2..32u32 {
                            let mut cq = 99u32;
                            umd_check_msaa_levels_wddm1_3(h_dev, child, sc, 0, &mut cq);
                            if has_msaa {
                                assert_eq!(
                                    cq, parent_q[sc as usize],
                                    "max_s={max_samples} child {child} != parent {parent} at sc={sc}"
                                );
                            } else {
                                assert_eq!(
                                    cq, 0,
                                    "max_s={max_samples} non-MSAA child {child} sc={sc} != 0"
                                );
                            }
                        }
                    }
                }
                drop(Box::from_raw(dev_ptr));
            }
        }
    }
}
