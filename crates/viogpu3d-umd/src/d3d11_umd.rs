//! Direct3D 11 WDDM User-Mode Display Driver (UMD) translating D3D11 DDI calls into VirGL 3D.

use std::collections::BTreeMap;
use std::mem::size_of;

use virtio_gpu_proto::format::{
    DxgiFormat, PipeBindFlags, PipeClearFlags, PipeFormat, PipePrimType, PipeShaderType,
    PipeTextureTarget,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuBox, VirtioGpuRect};
use virtio_gpu_proto::virgl::{
    VirglBlendState, VirglDrawVbo, VirglDsaState, VirglEncoder, VirglObjectType,
    VirglRasterizerState, VirglSamplerState, VirglScissor, VirglVertexBuffer, VirglVertexElement,
    VirglViewport,
};
use wddm_sys::nt::{
    BOOL, DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, HANDLE, HRESULT, PVOID, RECT, SIZE_T, S_OK, UINT,
};
use wddm_sys::umd::*;

use crate::dxbc_to_tgsi::{translate_dxbc_to_tgsi, ShaderTranslateError};
use crate::transport::{
    escape_attach_resource, escape_create_context, escape_create_resource_3d,
    escape_destroy_context, escape_destroy_resource, escape_detach_resource, escape_flush_scanout,
    escape_submit_3d, escape_transfer_from_host_3d, escape_transfer_to_host_3d, escape_wait_fence,
    D3dkmtTransport, EscapeTransport, WddmCallbackTransport,
};

/// UMD Adapter state created in `OpenAdapter10_2`.
pub struct UmdAdapter {
    pub h_rt_adapter: D3D10DDI_HRTADAPTER,
    pub interface_version: u32,
    pub runtime_version: u32,
    pub callbacks: *const D3DDDI_ADAPTERCALLBACKS,
}

/// Per-resource UMD metadata + lazily-allocated CPU shadow backing (for Map/Unmap, UpdateSubresource, Staging readback).
pub struct UmdResource {
    pub host_res_id: u32,
    pub h_rt_res: HANDLE,
    pub km_alloc_handle: D3DKMT_HANDLE,
    pub km_resource_handle: D3DKMT_HANDLE,
    pub kmd_owns_host_res: bool,
    pub is_primary: bool,
    pub dimension: u32,
    pub target: PipeTextureTarget,
    pub dxgi_format: DxgiFormat,
    pub pipe_format: PipeFormat,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub row_pitch: u32,
    pub depth_pitch: u32,
    pub byte_size: usize,
    pub shadow: Vec<u8>,
    pub mapped_for_write: bool,
}

impl UmdResource {
    /// Ensures the CPU shadow buffer is allocated before CPU reads/writes (`Map` / `UpdateSubresourceUP`).
    fn ensure_shadow(&mut self) {
        if self.shadow.is_empty() {
            let cap = self.byte_size.clamp(16, 128 * 1024 * 1024);
            self.shadow.resize(cap, 0);
        }
    }
}

/// D3D11 Device context translating D3D11 commands into VirGL command streams.
pub struct UmdDevice {
    pub transport: Box<dyn EscapeTransport>,
    pub h_rt_device: HANDLE,
    pub kt_callbacks: *const D3DDDI_DEVICECALLBACKS,
    pub dxgi_callbacks: *const DXGI_DDI_BASE_CALLBACKS,
    pub h_kmt_context: HANDLE,
    pub ctx_id: u32,
    pub sub_ctx_id: u32,
    pub encoder: VirglEncoder,
    pub next_obj_handle: u32,
    pub current_topology: PipePrimType,
    pub current_index_size: u32,
    pub shaders: BTreeMap<u32, PipeShaderType>,
    pub surfaces: BTreeMap<u32, u32>, // surface_handle -> host_res_id
    pub resources: Vec<u32>,
    pub last_submitted_fence: u64,
}

impl UmdDevice {
    /// Creates a new D3D11-over-VirGL UMD device backed by any `EscapeTransport`.
    pub fn new(mut transport: Box<dyn EscapeTransport>) -> Result<Self, viogpu_abi::ViogpuStatus> {
        let ctx_id = escape_create_context(transport.as_mut(), capset::VIRGL2, "viogpu3d-d3d11")?;
        let mut encoder = VirglEncoder::with_capacity(1024);
        encoder.create_sub_ctx(1);
        encoder.set_sub_ctx(1);
        Ok(Self {
            transport,
            h_rt_device: core::ptr::null_mut(),
            kt_callbacks: core::ptr::null(),
            dxgi_callbacks: core::ptr::null(),
            h_kmt_context: core::ptr::null_mut(),
            ctx_id,
            sub_ctx_id: 1,
            encoder,
            next_obj_handle: 1,
            current_topology: PipePrimType::Triangles,
            current_index_size: 4,
            shaders: BTreeMap::new(),
            surfaces: BTreeMap::new(),
            resources: Vec::new(),
            last_submitted_fence: 0,
        })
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
        let translated = translate_dxbc_to_tgsi(dxbc)?;
        let handle = self.alloc_handle();
        self.encoder.create_shader(
            handle,
            translated.stage,
            &translated.tgsi_text,
            translated.num_tokens,
        );
        self.shaders.insert(handle, translated.stage);
        Ok(handle)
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
        handle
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
        self.encoder.set_framebuffer_state(dsv_handle, rtv_handles);
    }

    pub fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32) {
        let vp = VirglViewport::from_d3d11(x, y, width, height, 0.0, 1.0);
        self.encoder.set_viewport_state(0, &[vp]);
    }

    pub fn set_vertex_buffers(&mut self, buffers: &[VirglVertexBuffer]) {
        self.encoder.set_vertex_buffers(buffers);
    }

    pub fn set_topology(&mut self, d3d_topology: u32) {
        self.current_topology = match d3d_topology {
            1 => PipePrimType::Points,
            2 => PipePrimType::Lines,
            3 => PipePrimType::LineStrip,
            4 => PipePrimType::Triangles,
            5 => PipePrimType::TriangleStrip,
            _ => PipePrimType::Triangles,
        };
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

    pub fn draw(&mut self, vertex_count: u32, start_vertex: u32) {
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_vertex,
            count: vertex_count,
            mode: self.current_topology,
            indexed: false,
            instance_count: 1,
            ..VirglDrawVbo::default()
        });
    }

    pub fn draw_indexed(&mut self, index_count: u32, start_index: u32, base_vertex: i32) {
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_index,
            count: index_count,
            mode: self.current_topology,
            indexed: true,
            instance_count: 1,
            index_bias: base_vertex,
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
        self.encoder.draw_vbo(&VirglDrawVbo {
            start: start_vertex,
            count: vertex_count_per_instance,
            mode: self.current_topology,
            indexed: false,
            instance_count,
            start_instance,
            ..VirglDrawVbo::default()
        });
    }

    pub fn dispatch(&mut self, groups_x: u32, groups_y: u32, groups_z: u32) {
        self.encoder
            .launch_grid([1, 1, 1], [groups_x, groups_y, groups_z]);
    }

    /// Flushes the encoded VirGL 3D command stream to `viogpu3d.sys` and returns the VirtIO fence ID.
    pub fn flush(&mut self) -> Result<u64, viogpu_abi::ViogpuStatus> {
        if self.encoder.is_empty() {
            return Ok(self.last_submitted_fence);
        }
        let cmd_bytes = self.encoder.to_bytes();
        self.encoder.clear_buffer();
        let fence = escape_submit_3d(self.transport.as_mut(), self.ctx_id, &cmd_bytes)?;
        self.last_submitted_fence = fence;
        Ok(fence)
    }

    /// Flushes and waits for GPU completion of the submitted fence.
    pub fn finish(&mut self, timeout_ms: u32) -> Result<bool, viogpu_abi::ViogpuStatus> {
        let fence = self.flush()?;
        if fence == 0 {
            return Ok(true);
        }
        escape_wait_fence(self.transport.as_mut(), fence, timeout_ms)
    }
}

impl Drop for UmdDevice {
    fn drop(&mut self) {
        let _ = self.flush();
        if !self.h_kmt_context.is_null()
            && !self.kt_callbacks.is_null()
            && !self.h_rt_device.is_null()
        {
            unsafe {
                if let Some(destroy_ctx) = (*self.kt_callbacks).pfnDestroyContextCb {
                    let req = D3DDDICB_DESTROYCONTEXT {
                        hContext: self.h_kmt_context,
                    };
                    let _ = destroy_ctx(self.h_rt_device, &req);
                }
            }
            self.h_kmt_context = core::ptr::null_mut();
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
    let mut pipe_bind = 0u32;
    if (bind & D3D10_DDI_BIND_VERTEX_BUFFER) != 0 {
        pipe_bind |= PipeBindFlags::VERTEX_BUFFER;
    }
    if (bind & D3D10_DDI_BIND_INDEX_BUFFER) != 0 {
        pipe_bind |= PipeBindFlags::INDEX_BUFFER;
    }
    if (bind & D3D10_DDI_BIND_CONSTANT_BUFFER) != 0 {
        pipe_bind |= PipeBindFlags::CONSTANT_BUFFER;
    }
    if (bind & D3D10_DDI_BIND_SHADER_RESOURCE) != 0 {
        pipe_bind |= PipeBindFlags::SAMPLER_VIEW;
    }
    if (bind & D3D10_DDI_BIND_STREAM_OUTPUT) != 0 {
        pipe_bind |= PipeBindFlags::STREAM_OUTPUT;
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
        pipe_bind |= PipeBindFlags::SHADER_BUFFER;
    }
    if pipe_bind == 0 {
        if dimension == D3D10DDIRESOURCE_BUFFER || dimension == D3D11DDIRESOURCE_BUFFEREX {
            pipe_bind = PipeBindFlags::VERTEX_BUFFER;
        } else {
            pipe_bind = PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::RENDER_TARGET;
        }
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

fn upload_resource_to_host(dev: &mut UmdDevice, res: &UmdResource) {
    if res.host_res_id == 0 || res.shadow.is_empty() {
        return;
    }
    if res.target == PipeTextureTarget::Buffer && res.shadow.len() <= 64 * 1024 {
        dev.encoder.resource_inline_write(
            res.host_res_id,
            0,
            0,
            res.shadow.len() as u32,
            0,
            0,
            0,
            0,
            res.shadow.len() as u32,
            1,
            1,
            &res.shadow,
        );
    } else {
        let _ = dev.flush();
        let box3d = VirtioGpuBox {
            x: 0,
            y: 0,
            z: 0,
            w: res.width.max(1),
            h: res.height.max(1),
            d: res.depth.max(1),
        };
        if let Ok(fence) = escape_transfer_to_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            res.host_res_id,
            box3d,
            0,
            0,
            res.row_pitch,
            res.depth_pitch,
            &res.shadow,
        ) {
            if fence != 0 {
                let _ = escape_wait_fence(dev.transport.as_mut(), fence, 1000);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Official WDDM D3D10.2 / D3D11 UMD FFI Callback Entry Points
// ---------------------------------------------------------------------------

#[inline]
fn umd_trace_enabled() -> bool {
    std::env::var("VIOGPU_UMD_TRACE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

#[inline]
fn is_desktop_compositor_shell_process() -> bool {
    if let Ok(path) = std::env::current_exe() {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            return name.eq_ignore_ascii_case("dwm.exe")
                || name.eq_ignore_ascii_case("logonui.exe")
                || name.eq_ignore_ascii_case("winlogon.exe")
                || name.eq_ignore_ascii_case("csrss.exe")
                || name.eq_ignore_ascii_case("wudfhost.exe")
                || name.eq_ignore_ascii_case("svchost.exe");
        }
    }
    false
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

    // When invoked by the real Windows D3D11/DXGI runtime (`pAdapterCallbacks != NULL`),
    // enable hardware D3D11-over-VirGL acceleration by default for all user applications unless:
    //   1. Explicitly disabled via emergency kill switch `VIOGPU_DISABLE_D3D11_UMD=1`.
    //   2. Running inside Windows desktop compositor / logon / RDP-IddCx host processes
    //      (`dwm.exe`, `LogonUI.exe`, `winlogon.exe`, `csrss.exe`, `WUDFHost.exe`, `svchost.exe`),
    //      which require full WDDM 2.0 D3D11.1+/DXGI1.4 MPO/DirectFlip/IddCx interop — let them
    //      fall back cleanly to WARP so RDP & desktop composition never black-screen or disconnect
    //      (override with `VIOGPU_ENABLE_DWM_UMD=1` for compositor testing).
    //   3. The host VirtIO-GPU does not advertise 3D VirGL (`VIRTIO_GPU_F_VIRGL`).
    if !(*args).pAdapterCallbacks.is_null() {
        let disabled = std::env::var("VIOGPU_DISABLE_D3D11_UMD")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if disabled {
            return DXGI_ERROR_UNSUPPORTED;
        }
        if is_desktop_compositor_shell_process() {
            let allow_dwm = std::env::var("VIOGPU_ENABLE_DWM_UMD")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if !allow_dwm {
                return DXGI_ERROR_UNSUPPORTED;
            }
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

unsafe extern "system" fn umd_get_supported_versions(
    _adapter: D3D10DDI_HADAPTER,
    entries: *mut u32,
    versions: *mut u64,
) -> HRESULT {
    if entries.is_null() {
        return E_INVALIDARG;
    }
    if versions.is_null() {
        *entries = 1;
        return S_OK;
    }
    if *entries >= 1 {
        *versions = D3D11_0_DDI_SUPPORTED;
        *entries = 1;
    }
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
        core::ptr::write_bytes(q.pData as *mut u8, 0, q.DataSize as usize);
        if q.DataSize >= 4 {
            let caps_u32 = q.pData as *mut u32;
            match q.Type {
                D3D11DDICAPS_3DPIPELINESUPPORT => {
                    *caps_u32 = D3D11DDI_3DPIPELINELEVEL_10_0_BIT
                        | D3D11DDI_3DPIPELINELEVEL_10_1_BIT
                        | D3D11DDI_3DPIPELINELEVEL_11_0_BIT;
                }
                D3D11DDICAPS_SHADER => {
                    *caps_u32 = D3D11DDICAPS_SHADER_COMPUTE_PLUS_RAW_AND_STRUCTURED_BUFFERS_IN_SHADER_4_X;
                }
                D3D11DDICAPS_THREADING => {
                    *caps_u32 = 0; // Single-threaded immediate context
                }
                _ => {}
            }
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
                h_rt_device: core::ptr::null_mut(),
                kt_callbacks: core::ptr::null(),
                dxgi_callbacks: core::ptr::null(),
                h_kmt_context: core::ptr::null_mut(),
                ctx_id: 0,
                sub_ctx_id: 1,
                encoder: VirglEncoder::new(),
                next_obj_handle: 1,
                current_topology: PipePrimType::Triangles,
                current_index_size: 4,
                shaders: BTreeMap::new(),
                surfaces: BTreeMap::new(),
                resources: Vec::new(),
                last_submitted_fence: 0,
            })
        }
    };

    dev.h_rt_device = (*args).hRTDevice.handle;
    dev.kt_callbacks = (*args).pKTCallbacks;
    dev.dxgi_callbacks = (*args).DXGIBaseDDI.pDXGIBaseCallbacks;

    // Create a lightweight WDDM scheduler context on Node 0 so `DXGI_DDI_BASE_CALLBACKS::pfnPresentCb`
    // can submit kernel present notifications (`D3DKMTPresent` -> `DxgkDdiPresent`) to `dxgkrnl` / DWM.
    if !dev.kt_callbacks.is_null() && !dev.h_rt_device.is_null() {
        if let Some(create_ctx_cb) = (*dev.kt_callbacks).pfnCreateContextCb {
            let mut ctx_cb: D3DDDICB_CREATECONTEXT = core::mem::zeroed();
            ctx_cb.NodeOrdinal = 0;
            ctx_cb.EngineAffinity = 1;
            let hr = create_ctx_cb(dev.h_rt_device, &mut ctx_cb);
            if hr == S_OK && !ctx_cb.hContext.is_null() {
                dev.h_kmt_context = ctx_cb.hContext;
            }
        }
    }

    let slot = (*args).hDrvDevice.pDrvPrivate as *mut *mut UmdDevice;
    *slot = Box::into_raw(dev);

    // Populate DXGI Base DDI function table if requested by DXGI/D3D11 runtime.
    if !(*args).DXGIBaseDDI.pDXGIDDIBaseFunctions.is_null() {
        let dxgi = &mut *(*args).DXGIBaseDDI.pDXGIDDIBaseFunctions;
        dxgi.pfnPresent = Some(dxgi_present);
        dxgi.pfnGetGammaCaps = Some(dxgi_get_gamma_caps);
        dxgi.pfnSetDisplayMode = Some(dxgi_set_display_mode);
        dxgi.pfnSetResourcePriority = Some(dxgi_set_resource_priority);
        dxgi.pfnQueryResourceResidency = Some(dxgi_query_resource_residency);
        dxgi.pfnRotateResourceIdentities = Some(dxgi_rotate_resource_identities);
        dxgi.pfnBlt = Some(dxgi_blt);
        // Only fill DXGI 1.1+ slot if interface version is D3D11+
        if (*args).Interface >= D3D11_0_DDI_INTERFACE_VERSION {
            dxgi.pfnResolveSharedResource = Some(dxgi_resolve_shared_resource);
        }
    }

    let f = &mut *(*args).p11DeviceFuncs;
    // Populate every slot with a zero-returning safe default first so CFG / d3d11.dll never
    // dereferences NULL or receives uninitialized RAX from a void stub.
    let slots = core::slice::from_raw_parts_mut(
        (f as *mut D3D11DDI_DEVICEFUNCS) as *mut PVOID,
        size_of::<D3D11DDI_DEVICEFUNCS>() / size_of::<PVOID>(),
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
    f.pfnGsSetShader = umd_gs_set_shader as PVOID;
    f.pfnIaSetTopology = Some(umd_ia_set_topology);
    f.pfnStagingResourceMap = umd_resource_map as PVOID;
    f.pfnStagingResourceUnmap = umd_resource_unmap as PVOID;
    f.pfnVsSetShaderResources = umd_vs_set_shader_resources as PVOID;
    f.pfnVsSetSamplers = umd_vs_set_samplers as PVOID;
    f.pfnSetRenderTargets = umd_set_render_targets as PVOID;
    f.pfnSetBlendState = Some(umd_set_blend_state);
    f.pfnSetDepthStencilState = Some(umd_set_depth_stencil_state);
    f.pfnSetRasterizerState = Some(umd_set_rasterizer_state);
    f.pfnResourceCopyRegion = umd_resource_copy_region as PVOID;
    f.pfnResourceUpdateSubresourceUP = umd_resource_update_subresource_up as PVOID;
    f.pfnSetViewports = Some(umd_set_viewports);
    f.pfnSetScissorRects = Some(umd_set_scissor_rects);
    f.pfnClearRenderTargetView = Some(umd_clear_rtv);
    f.pfnClearDepthStencilView = Some(umd_clear_dsv);
    f.pfnQueryGetData = umd_query_get_data as PVOID;
    f.pfnFlush = Some(umd_flush);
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
    f.pfnHsSetShader = umd_hs_set_shader as PVOID;
    f.pfnDsSetShader = umd_ds_set_shader as PVOID;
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
    f.pfnDispatch = Some(umd_dispatch);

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
        let _ = dev.finish(2000);
        let h_src = D3D10DDI_HRESOURCE {
            pDrvPrivate: p.hSurfaceToPresent as PVOID,
        };
        let h_dst = D3D10DDI_HRESOURCE {
            pDrvPrivate: p.hDstResource as PVOID,
        };
        let dst_km_alloc = get_res(h_dst).map_or(0, |d| d.km_alloc_handle);
        if let Some(src) = get_res(h_src) {
            let mut presented_via_cb = false;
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
                        presented_via_cb = true;
                    } else if umd_trace_enabled() {
                        eprintln!(
                            "[viogpu3d_umd] pfnPresentCb returned 0x{:08X} (src_km={} dst_km={} hCtx={:p})",
                            hr as u32, src.km_alloc_handle, dst_km_alloc, dev.h_kmt_context
                        );
                    }
                }
            }
            if (!presented_via_cb || src.is_primary) && src.host_res_id != 0 {
                let rect = VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: src.width.max(1),
                    height: src.height.max(1),
                };
                let _ = escape_flush_scanout(dev.transport.as_mut(), 0, src.host_res_id, rect);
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
                dev.encoder.resource_copy_region(
                    dst.host_res_id,
                    b.DstSubresource,
                    b.DstLeft,
                    b.DstTop,
                    0,
                    src.host_res_id,
                    b.SrcSubresource,
                    0,
                    0,
                    0,
                    w,
                    h,
                    1,
                );
            }
        }
    } else {
        umd_resource_copy(h_dev, h_dst, h_src);
    }
    if let Some(dev) = get_dev(h_dev) {
        let _ = dev.finish(2000);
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

unsafe extern "system" fn dxgi_rotate_resource_identities(_args: PVOID) -> HRESULT {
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
        if let Some(dev) = get_dev(h_dev) {
            let _ = dev.finish(2000);
        }
    }
    S_OK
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
    if is_primary {
        // Prefer copy/blt presentation style so RDP & windowed DXGI swapchains never require hardware flip.
        (*desc.pPrimaryDesc).DriverFlags |= DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT;
    }

    let (width, height, depth) = if !desc.pMipInfoList.is_null() {
        let m0 = &*desc.pMipInfoList;
        (
            m0.TexelWidth.max(1),
            m0.TexelHeight.max(1),
            m0.TexelDepth.max(1),
        )
    } else {
        (1, 1, 1)
    };

    let target = map_d3d11_dimension(desc.ResourceDimension);
    let dxgi_fmt = DxgiFormat::from_u32(desc.Format);
    let pipe_fmt = if target == PipeTextureTarget::Buffer {
        PipeFormat::R8Unorm
    } else {
        match dxgi_fmt.to_pipe_format() {
            PipeFormat::None => PipeFormat::B8G8R8A8Unorm,
            f => f,
        }
    };
    let bpp = pipe_fmt.bytes_per_pixel().max(1);
    let (row_pitch, num_rows) = if target == PipeTextureTarget::Buffer {
        (width, 1u32)
    } else if pipe_fmt.is_block_compressed() {
        (
            width.div_ceil(4).max(1).saturating_mul(bpp),
            height.div_ceil(4).max(1),
        )
    } else {
        (width.saturating_mul(bpp), height)
    };
    let depth_pitch = row_pitch.saturating_mul(num_rows);
    let total_bytes = (depth_pitch as usize).saturating_mul(depth as usize).max(1);
    let pipe_bind = map_d3d11_bind_flags(desc.BindFlags, desc.ResourceDimension);

    let mut host_res_id = if dev.ctx_id != 0 {
        escape_create_resource_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            target as u32,
            pipe_fmt as u32,
            pipe_bind,
            width,
            height,
            depth,
        )
        .unwrap_or(0)
    } else {
        0
    };

    // Register shareable, presentable, remote (RDP), cross-adapter, or primary surfaces with
    // `dxgkrnl.sys` via `pfnAllocateCb` so `IDXGIResource::GetSharedHandle`, cross-process
    // `OpenResource`, and `DXGI_DDI_BASE_CALLBACKS::pfnPresentCb` work seamlessly (including DWM).
    let is_present = (desc.BindFlags & D3D10_DDI_BIND_PRESENT) != 0;
    let is_shared = (desc.MiscFlags
        & (D3D10_DDI_RESOURCE_MISC_SHARED
            | D3D10_DDI_RESOURCE_MISC_DISCARD_ON_PRESENT
            | D3D11_DDI_RESOURCE_MISC_SHARED_KEYEDMUTEX
            | D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE
            | D3D10_DDI_RESOURCE_MISC_REMOTE
            | D3DWDDM1_3DDI_RESOURCE_MISC_CROSS_ADAPTER
            | D3DWDDM2_0DDI_RESOURCE_MISC_DISPLAYABLE_SURFACE))
        != 0;
    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut km_resource_handle: D3DKMT_HANDLE = 0;
    let mut kmd_owns_host_res = false;

    if (is_primary || is_present || is_shared)
        && !dev.kt_callbacks.is_null()
        && !dev.h_rt_device.is_null()
    {
        if let Some(alloc_cb_fn) = (*dev.kt_callbacks).pfnAllocateCb {
            let mut priv_data = viogpu_abi::ViogpuAllocationPrivateData {
                magic: viogpu_abi::VIOGPU_ABI_MAGIC,
                version: viogpu_abi::VIOGPU_ABI_VERSION,
                flags: 0,
                target: target as u32,
                pipe_format: pipe_fmt as u32,
                bind_flags: pipe_bind,
                width,
                height,
                depth,
                array_size: desc.ArraySize.max(1),
                mip_levels: desc.MipLevels.max(1),
                sample_count: desc.SampleDesc.Count,
                pitch: row_pitch,
                is_primary: u32::from(is_primary),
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

            let mut hr = alloc_cb_fn(dev.h_rt_device, &mut alloc_cb);
            if hr != S_OK && is_primary {
                alloc_info.VidPnSourceId = (*desc.pPrimaryDesc).VidPnSourceId;
                alloc_info.Flags = 1; // Primary
                hr = alloc_cb_fn(dev.h_rt_device, &mut alloc_cb);
            }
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
            } else if umd_trace_enabled() {
                eprintln!(
                    "[viogpu3d_umd] pfnAllocateCb returned 0x{:08X} (w={} h={} primary={} present={} shared={})",
                    hr as u32, width, height, is_primary, is_present, is_shared
                );
            }
        }
    }

    let mut shadow = Vec::new();
    if !desc.pInitialDataUP.is_null() {
        let init = &*desc.pInitialDataUP;
        if !init.pSysMem.is_null() {
            shadow.resize(total_bytes.clamp(16, 128 * 1024 * 1024), 0);
            let src_ptr = init.pSysMem as *const u8;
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
                for y in 0..(num_rows as usize) {
                    let dst_off = y * rp;
                    let src_off = y * src_pitch;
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

    let res = Box::new(UmdResource {
        host_res_id,
        h_rt_res: h_rt_res.handle,
        km_alloc_handle,
        km_resource_handle,
        kmd_owns_host_res,
        is_primary,
        dimension: desc.ResourceDimension,
        target,
        dxgi_format: dxgi_fmt,
        pipe_format: pipe_fmt,
        width,
        height,
        depth,
        row_pitch,
        depth_pitch,
        byte_size: total_bytes,
        shadow,
        mapped_for_write: false,
    });

    if !desc.pInitialDataUP.is_null() && res.host_res_id != 0 {
        upload_resource_to_host(dev, &res);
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
    let mut is_primary = false;
    let mut target = PipeTextureTarget::Texture2d;
    let mut pipe_format = PipeFormat::B8G8R8A8Unorm;
    let mut dxgi_format = DxgiFormat::B8G8R8A8Unorm;
    let mut width = 256u32;
    let mut height = 256u32;
    let mut depth = 1u32;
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
                    is_primary = priv_data.is_primary != 0;
                    target = PipeTextureTarget::from_u32(priv_data.target);
                    pipe_format =
                        PipeFormat::from_u32(priv_data.pipe_format).unwrap_or(PipeFormat::B8G8R8A8Unorm);
                    dxgi_format = pipe_format.to_dxgi_format();
                    width = priv_data.width.max(1);
                    height = priv_data.height.max(1);
                    depth = priv_data.depth.max(1);
                    let bpp = pipe_format.bytes_per_pixel().max(1);
                    let (calc_rp, num_rows) = if target == PipeTextureTarget::Buffer {
                        (width, 1u32)
                    } else if pipe_format.is_block_compressed() {
                        (
                            width.div_ceil(4).max(1).saturating_mul(bpp),
                            height.div_ceil(4).max(1),
                        )
                    } else {
                        (width.saturating_mul(bpp), height)
                    };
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

    let res = Box::new(UmdResource {
        host_res_id,
        h_rt_res: h_rt_res.handle,
        km_alloc_handle,
        km_resource_handle,
        kmd_owns_host_res,
        is_primary,
        dimension,
        target,
        dxgi_format,
        pipe_format,
        width,
        height,
        depth,
        row_pitch,
        depth_pitch,
        byte_size,
        shadow: Vec::new(),
        mapped_for_write: false,
    });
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
            if res.host_res_id != 0 {
                let _ = dev.flush();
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
                if let Some(dealloc_cb_fn) = (*dev.kt_callbacks).pfnDeallocateCb {
                    let handle_list = [res.km_alloc_handle];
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
    _subresource: UINT,
    map_type: UINT,
    _map_flags: UINT,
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
    res.mapped_for_write = wants_write;
    res.ensure_shadow();

    if wants_read && res.host_res_id != 0 && !res.shadow.is_empty() {
        if let Some(dev) = get_dev(h_dev) {
            let _ = dev.finish(2000);
            let box3d = VirtioGpuBox {
                x: 0,
                y: 0,
                z: 0,
                w: res.width.max(1),
                h: res.height.max(1),
                d: res.depth.max(1),
            };
            let _ = escape_transfer_from_host_3d(
                dev.transport.as_mut(),
                dev.ctx_id,
                res.host_res_id,
                box3d,
                0,
                0,
                res.row_pitch,
                res.depth_pitch,
                &mut res.shadow,
            );
        }
    }

    (*mapped).pData = res.shadow.as_mut_ptr() as PVOID;
    (*mapped).RowPitch = res.row_pitch;
    (*mapped).DepthPitch = res.depth_pitch;
}

unsafe extern "system" fn umd_resource_unmap(
    h_dev: D3D10DDI_HDEVICE,
    h_res: D3D10DDI_HRESOURCE,
    _subresource: UINT,
) {
    let Some(res) = get_res(h_res) else {
        return;
    };
    if res.mapped_for_write {
        res.mapped_for_write = false;
        if let Some(dev) = get_dev(h_dev) {
            upload_resource_to_host(dev, res);
        }
    }
}

unsafe extern "system" fn umd_resource_is_staging_busy(
    _h_dev: D3D10DDI_HDEVICE,
    _h_res: D3D10DDI_HRESOURCE,
) -> BOOL {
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
    // Only subresource 0 is backed by `res.shadow`; higher mip levels/slices have smaller
    // dimensions than `res.width x res.height`, so never over-read `src_data` for them.
    if dst_subresource != 0 {
        return;
    }
    res.ensure_shadow();
    let src_ptr = src_data as *const u8;
    if res.target == PipeTextureTarget::Buffer {
        let buf_limit = (res.width as usize).min(res.shadow.len());
        let (start, len) = if !dst_box.is_null() {
            let b = &*dst_box;
            let s = (b.left.max(0) as usize).min(buf_limit);
            let e = (b.right.max(b.left) as usize).min(buf_limit);
            (s, e.saturating_sub(s))
        } else {
            (0, buf_limit)
        };
        if len > 0 && start + len <= res.shadow.len() {
            core::ptr::copy_nonoverlapping(src_ptr, res.shadow.as_mut_ptr().add(start), len);
        }
    } else {
        let bpp = res.pipe_format.bytes_per_pixel().max(1) as usize;
        let is_bc = res.pipe_format.is_block_compressed();
        let row_p = res.row_pitch as usize;
        let total_rows = if is_bc {
            res.height.div_ceil(4).max(1) as usize
        } else {
            res.height.max(1) as usize
        };

        let (bx_bytes, by_rows, copy_bytes, copy_rows) = if !dst_box.is_null() {
            let b = &*dst_box;
            let x0 = b.left.max(0) as usize;
            let y0 = b.top.max(0) as usize;
            let x1 = (b.right.max(b.left) as usize).min(res.width as usize);
            let y1 = (b.bottom.max(b.top) as usize).min(res.height as usize);
            if is_bc {
                let bx0 = x0 / 4;
                let by0 = y0 / 4;
                let bw = x1.saturating_sub(x0).div_ceil(4);
                let bh = y1.saturating_sub(y0).div_ceil(4);
                (bx0 * bpp, by0, bw * bpp, bh)
            } else {
                (x0 * bpp, y0, x1.saturating_sub(x0) * bpp, y1.saturating_sub(y0))
            }
        } else {
            (0, 0, row_p, total_rows)
        };

        let src_p = if src_row_pitch > 0 {
            src_row_pitch as usize
        } else {
            copy_bytes
        };
        let safe_row_bytes = copy_bytes
            .min(src_p)
            .min(row_p.saturating_sub(bx_bytes));
        let safe_rows = copy_rows.min(total_rows.saturating_sub(by_rows));

        if safe_row_bytes > 0 && safe_rows > 0 {
            for y in 0..safe_rows {
                let dst_off = (by_rows + y) * row_p + bx_bytes;
                let src_off = y * src_p;
                if dst_off + safe_row_bytes <= res.shadow.len() {
                    core::ptr::copy_nonoverlapping(
                        src_ptr.add(src_off),
                        res.shadow.as_mut_ptr().add(dst_off),
                        safe_row_bytes,
                    );
                }
            }
        }
    }

    if let Some(dev) = get_dev(h_dev) {
        upload_resource_to_host(dev, res);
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
    let w = dst.width.min(src.width).max(1);
    let h = dst.height.min(src.height).max(1);
    let d = dst.depth.min(src.depth).max(1);
    if dst.host_res_id != 0 && src.host_res_id != 0 {
        dev.encoder
            .resource_copy_region(dst.host_res_id, 0, 0, 0, 0, src.host_res_id, 0, 0, 0, 0, w, h, d);
    }
    let copy_len = dst.shadow.len().min(src.shadow.len());
    if copy_len > 0 {
        dst.shadow[..copy_len].copy_from_slice(&src.shadow[..copy_len]);
    }
}

unsafe extern "system" fn umd_resource_resolve_subresource(
    h_dev: D3D10DDI_HDEVICE,
    h_dst: D3D10DDI_HRESOURCE,
    _dst_subres: UINT,
    h_src: D3D10DDI_HRESOURCE,
    _src_subres: UINT,
    _resolve_format: UINT,
) {
    umd_resource_copy(h_dev, h_dst, h_src);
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
    let (sx, sy, sz, w, h, d) = if !src_box.is_null() {
        let b = &*src_box;
        (
            b.left.max(0) as u32,
            b.top.max(0) as u32,
            b.front.max(0) as u32,
            (b.right - b.left).max(1) as u32,
            (b.bottom - b.top).max(1) as u32,
            (b.back - b.front).max(1) as u32,
        )
    } else {
        (0, 0, 0, src.width.max(1), src.height.max(1), src.depth.max(1))
    };
    if dst.host_res_id != 0 && src.host_res_id != 0 {
        dev.encoder.resource_copy_region(
            dst.host_res_id,
            dst_subres,
            dst_x,
            dst_y,
            dst_z,
            src.host_res_id,
            src_subres,
            sx,
            sy,
            sz,
            w,
            h,
            d,
        );
    }
}

// ---------------------------------------------------------------------------
// Views, Render Targets, Shaders, Input Layouts, States & Capabilities
// ---------------------------------------------------------------------------

unsafe extern "system" fn umd_calc_handle_size(_h_dev: D3D10DDI_HDEVICE, _arg: PVOID) -> SIZE_T {
    size_of::<u64>()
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
    let res_id = get_res(desc.hDrvResource).map_or(0, |r| r.host_res_id);
    if res_id != 0 {
        let fmt = DxgiFormat::from_u32(desc.Format);
        let handle = dev.create_render_target_view(res_id, fmt);
        write_handle_u32(h_rtv.pDrvPrivate, handle);
    } else {
        write_handle_u32(h_rtv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_destroy_render_target_view(
    h_dev: D3D10DDI_HDEVICE,
    h_rtv: D3D10DDI_HRENDERTARGETVIEW,
) {
    let handle = read_handle_u32(h_rtv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder.destroy_object(VirglObjectType::Surface, handle);
            dev.surfaces.remove(&handle);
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
    let res_id = get_res(desc.hDrvResource).map_or(0, |r| r.host_res_id);
    if res_id != 0 {
        let handle = dev.alloc_handle();
        let fmt = match DxgiFormat::from_u32(desc.Format).to_pipe_format() {
            PipeFormat::None => PipeFormat::Z24UnormS8Uint,
            f => f,
        };
        dev.encoder.create_surface(handle, res_id, fmt, 0, 0, 0);
        write_handle_u32(h_dsv.pDrvPrivate, handle);
    } else {
        write_handle_u32(h_dsv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_destroy_depth_stencil_view(
    h_dev: D3D10DDI_HDEVICE,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
) {
    let handle = read_handle_u32(h_dsv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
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
    let res_id = get_res(desc.hDrvResource).map_or(0, |r| r.host_res_id);
    if res_id != 0 {
        let handle = dev.alloc_handle();
        let fmt = match DxgiFormat::from_u32(desc.Format).to_pipe_format() {
            PipeFormat::None => PipeFormat::B8G8R8A8Unorm,
            f => f,
        };
        dev.encoder
            .create_sampler_view(handle, res_id, fmt, 0, 0, 0, 0, [0, 1, 2, 3]);
        write_handle_u32(h_srv.pDrvPrivate, handle);
    } else {
        write_handle_u32(h_srv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_destroy_shader_resource_view(
    h_dev: D3D10DDI_HDEVICE,
    h_srv: D3D10DDI_HSHADERRESOURCEVIEW,
) {
    let handle = read_handle_u32(h_srv.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder
                .destroy_object(VirglObjectType::SamplerView, handle);
        }
        write_handle_u32(h_srv.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_set_render_targets(
    h_dev: D3D10DDI_HDEVICE,
    rtvs: *const D3D10DDI_HRENDERTARGETVIEW,
    num_rtvs: UINT,
    _clear_slots: UINT,
    h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
    _uavs: PVOID,
    _uav_initial_counts: PVOID,
    _uav_start_slot: UINT,
    _num_uavs: UINT,
    _uav_range_start: UINT,
    _uav_range_count: UINT,
) {
    let Some(dev) = get_dev(h_dev) else {
        return;
    };
    let mut handles = Vec::with_capacity(num_rtvs as usize);
    if !rtvs.is_null() {
        for i in 0..(num_rtvs as usize) {
            let h = read_handle_u32((*rtvs.add(i)).pDrvPrivate);
            handles.push(h);
        }
    }
    let dsv = read_handle_u32(h_dsv.pDrvPrivate);
    dev.set_render_targets(&handles, dsv);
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
    let mut elements = Vec::with_capacity(desc.NumElements as usize);
    if !desc.pVertexElements.is_null() {
        for i in 0..(desc.NumElements as usize) {
            let el = &*desc.pVertexElements.add(i);
            let fmt = match DxgiFormat::from_u32(el.Format).to_pipe_format() {
                PipeFormat::None => PipeFormat::R32G32B32A32Float,
                f => f,
            };
            elements.push(VirglVertexElement {
                src_offset: el.AlignedByteOffset,
                instance_divisor: if el.InputSlotClass == 1 {
                    el.InstanceDataStepRate
                } else {
                    0
                },
                vertex_buffer_index: el.InputSlot,
                src_format: fmt,
            });
        }
    }
    let handle = dev.create_input_layout(&elements);
    write_handle_u32(h_layout.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_destroy_element_layout(
    h_dev: D3D10DDI_HDEVICE,
    h_layout: D3D10DDI_HELEMENTLAYOUT,
) {
    let handle = read_handle_u32(h_layout.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder
                .destroy_object(VirglObjectType::VertexElements, handle);
        }
        write_handle_u32(h_layout.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_blend_state(
    h_dev: D3D10DDI_HDEVICE,
    _desc: PVOID,
    h_blend: D3D10DDI_HBLENDSTATE,
    _h_rt_blend: D3D10DDI_HRTBLENDSTATE,
) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = dev.create_blend_state(&VirglBlendState::default());
        write_handle_u32(h_blend.pDrvPrivate, handle);
    }
}

unsafe extern "system" fn umd_destroy_blend_state(
    h_dev: D3D10DDI_HDEVICE,
    h_blend: D3D10DDI_HBLENDSTATE,
) {
    let handle = read_handle_u32(h_blend.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder.destroy_object(VirglObjectType::Blend, handle);
        }
        write_handle_u32(h_blend.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    _desc: PVOID,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
    _h_rt_dsa: D3D10DDI_HRTDEPTHSTENCILSTATE,
) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = dev.create_depth_stencil_state(&VirglDsaState::default());
        write_handle_u32(h_dsa.pDrvPrivate, handle);
    }
}

unsafe extern "system" fn umd_destroy_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
) {
    let handle = read_handle_u32(h_dsa.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder.destroy_object(VirglObjectType::Dsa, handle);
        }
        write_handle_u32(h_dsa.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    _desc: PVOID,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
    _h_rt_rs: D3D10DDI_HRTRASTERIZERSTATE,
) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = dev.create_rasterizer_state(&VirglRasterizerState::default());
        write_handle_u32(h_rs.pDrvPrivate, handle);
    }
}

unsafe extern "system" fn umd_destroy_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
) {
    let handle = read_handle_u32(h_rs.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder
                .destroy_object(VirglObjectType::Rasterizer, handle);
        }
        write_handle_u32(h_rs.pDrvPrivate, 0);
    }
}

unsafe extern "system" fn umd_create_sampler(
    h_dev: D3D10DDI_HDEVICE,
    _desc: PVOID,
    h_samp: D3D10DDI_HSAMPLER,
    _h_rt_samp: D3D10DDI_HRTSAMPLER,
) {
    if let Some(dev) = get_dev(h_dev) {
        let handle = dev.alloc_handle();
        dev.encoder
            .create_sampler_state(handle, &VirglSamplerState::default());
        write_handle_u32(h_samp.pDrvPrivate, handle);
    }
}

unsafe extern "system" fn umd_destroy_sampler(
    h_dev: D3D10DDI_HDEVICE,
    h_samp: D3D10DDI_HSAMPLER,
) {
    let handle = read_handle_u32(h_samp.pDrvPrivate);
    if handle != 0 {
        if let Some(dev) = get_dev(h_dev) {
            dev.encoder
                .destroy_object(VirglObjectType::SamplerState, handle);
        }
        write_handle_u32(h_samp.pDrvPrivate, 0);
    }
}

unsafe fn create_shader_common(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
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
    let handle = dev.create_shader_from_dxbc(raw_bytes).unwrap_or(0);
    write_handle_u32(h_shader.pDrvPrivate, handle);
}

unsafe extern "system" fn umd_create_vertex_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    _sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader);
}

unsafe extern "system" fn umd_create_pixel_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    _sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader);
}

unsafe extern "system" fn umd_create_compute_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
) {
    create_shader_common(h_dev, shader_code, h_shader);
}

unsafe extern "system" fn umd_create_geometry_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    _sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader);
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
    _sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader);
}

unsafe extern "system" fn umd_create_domain_shader(
    h_dev: D3D10DDI_HDEVICE,
    shader_code: *const UINT,
    h_shader: D3D10DDI_HSHADER,
    _h_rt_shader: D3D10DDI_HRTSHADER,
    _sigs: PVOID,
) {
    create_shader_common(h_dev, shader_code, h_shader);
}

unsafe extern "system" fn umd_create_query(
    _h_dev: D3D10DDI_HDEVICE,
    _args: PVOID,
    h_query: D3D10DDI_HQUERY,
    _h_rt_query: D3D10DDI_HRTQUERY,
) {
    write_handle_u32(h_query.pDrvPrivate, 1);
}

unsafe extern "system" fn umd_destroy_query(
    _h_dev: D3D10DDI_HDEVICE,
    h_query: D3D10DDI_HQUERY,
) {
    write_handle_u32(h_query.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_create_uav(
    _h_dev: D3D10DDI_HDEVICE,
    _args: PVOID,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
    _h_rt_uav: D3D10DDI_HRTSHADERRESOURCEVIEW,
) {
    write_handle_u32(h_uav.pDrvPrivate, 0);
}

unsafe extern "system" fn umd_destroy_uav(
    _h_dev: D3D10DDI_HDEVICE,
    h_uav: D3D10DDI_HSHADERRESOURCEVIEW,
) {
    write_handle_u32(h_uav.pDrvPrivate, 0);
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
            dev.encoder.destroy_object(VirglObjectType::Shader, handle);
            dev.shaders.remove(&handle);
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
    for i in 0..(num_buffers as usize) {
        let h = *buffers.add(i);
        let (res_id, len) = get_res(h).map_or((0, 0), |r| (r.host_res_id, r.width));
        dev.encoder
            .set_uniform_buffer(stage, start_slot + i as u32, 0, len, res_id);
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
    if views.is_null() || num_views == 0 {
        return;
    }
    let mut handles = Vec::with_capacity(num_views as usize);
    for i in 0..(num_views as usize) {
        handles.push(read_handle_u32((*views.add(i)).pDrvPrivate));
    }
    dev.encoder.set_sampler_views(stage, start_slot, &handles);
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
    if samplers.is_null() || num_samplers == 0 {
        return;
    }
    let mut handles = Vec::with_capacity(num_samplers as usize);
    for i in 0..(num_samplers as usize) {
        handles.push(read_handle_u32((*samplers.add(i)).pDrvPrivate));
    }
    dev.encoder
        .bind_sampler_states(stage, start_slot, &handles);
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

unsafe extern "system" fn umd_vs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder
            .bind_shader(read_handle_u32(h_shader.pDrvPrivate), PipeShaderType::Vertex);
    }
}

unsafe extern "system" fn umd_ps_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_shader(
            read_handle_u32(h_shader.pDrvPrivate),
            PipeShaderType::Fragment,
        );
    }
}

unsafe extern "system" fn umd_cs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_shader(
            read_handle_u32(h_shader.pDrvPrivate),
            PipeShaderType::Compute,
        );
    }
}

unsafe extern "system" fn umd_gs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_shader(
            read_handle_u32(h_shader.pDrvPrivate),
            PipeShaderType::Geometry,
        );
    }
}

unsafe extern "system" fn umd_hs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_shader(
            read_handle_u32(h_shader.pDrvPrivate),
            PipeShaderType::TessCtrl,
        );
    }
}

unsafe extern "system" fn umd_ds_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_shader(
            read_handle_u32(h_shader.pDrvPrivate),
            PipeShaderType::TessEval,
        );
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

unsafe extern "system" fn umd_draw(h_dev: D3D10DDI_HDEVICE, count: UINT, start: UINT) {
    if let Some(dev) = get_dev(h_dev) {
        dev.draw(count, start);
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
        dev.encoder.draw_vbo(&VirglDrawVbo {
            start: start_idx,
            count: idx_per_inst,
            mode: dev.current_topology,
            indexed: true,
            instance_count: inst_count,
            index_bias: base_vtx,
            start_instance: start_inst,
            ..VirglDrawVbo::default()
        });
    }
}

unsafe extern "system" fn umd_ia_set_input_layout(
    h_dev: D3D10DDI_HDEVICE,
    h_layout: D3D10DDI_HELEMENTLAYOUT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_object(
            VirglObjectType::VertexElements,
            read_handle_u32(h_layout.pDrvPrivate),
        );
    }
}

unsafe extern "system" fn umd_ia_set_vertex_buffers(
    h_dev: D3D10DDI_HDEVICE,
    _start_slot: UINT,
    num_buffers: UINT,
    buffers: *const D3D10DDI_HRESOURCE,
    strides: *const UINT,
    offsets: *const UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        if buffers.is_null() || strides.is_null() || offsets.is_null() {
            return;
        }
        let mut vbs = Vec::with_capacity(num_buffers as usize);
        for i in 0..(num_buffers as usize) {
            let res_handle = get_res(*buffers.add(i)).map_or(0, |r| r.host_res_id);
            vbs.push(VirglVertexBuffer {
                stride: *strides.add(i),
                offset: *offsets.add(i),
                res_handle,
            });
        }
        dev.set_vertex_buffers(&vbs);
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
        dev.current_index_size = index_size;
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
    _sample_mask: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_object(
            VirglObjectType::Blend,
            read_handle_u32(h_blend.pDrvPrivate),
        );
        if !blend_factor.is_null() {
            dev.encoder.set_blend_color(*blend_factor);
        }
    }
}

unsafe extern "system" fn umd_set_depth_stencil_state(
    h_dev: D3D10DDI_HDEVICE,
    h_dsa: D3D10DDI_HDEPTHSTENCILSTATE,
    stencil_ref: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder
            .bind_object(VirglObjectType::Dsa, read_handle_u32(h_dsa.pDrvPrivate));
        dev.encoder
            .set_stencil_ref((stencil_ref & 0xff) as u8, (stencil_ref & 0xff) as u8);
    }
}

unsafe extern "system" fn umd_set_rasterizer_state(
    h_dev: D3D10DDI_HDEVICE,
    h_rs: D3D10DDI_HRASTERIZERSTATE,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder.bind_object(
            VirglObjectType::Rasterizer,
            read_handle_u32(h_rs.pDrvPrivate),
        );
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
        let mut vps = Vec::with_capacity(num_viewports as usize);
        for i in 0..(num_viewports as usize) {
            let v = &*viewports.add(i);
            vps.push(VirglViewport::from_d3d11(
                v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth,
            ));
        }
        dev.encoder.set_viewport_state(0, &vps);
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
            return;
        }
        let mut out = Vec::with_capacity(num_rects as usize);
        for i in 0..(num_rects as usize) {
            let r = &*rects.add(i);
            out.push(VirglScissor {
                minx: r.left.max(0) as u16,
                miny: r.top.max(0) as u16,
                maxx: r.right.max(0) as u16,
                maxy: r.bottom.max(0) as u16,
            });
        }
        dev.encoder.set_scissor_state(0, &out);
    }
}

unsafe extern "system" fn umd_clear_rtv(
    h_dev: D3D10DDI_HDEVICE,
    _h_rtv: D3D10DDI_HRENDERTARGETVIEW,
    color: *const [f32; 4],
) {
    if let Some(dev) = get_dev(h_dev) {
        let rgba = if color.is_null() {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            *color
        };
        dev.clear_render_target(rgba);
    }
}

unsafe extern "system" fn umd_clear_dsv(
    h_dev: D3D10DDI_HDEVICE,
    _h_dsv: D3D10DDI_HDEPTHSTENCILVIEW,
    flags: UINT,
    depth: f32,
    stencil: u8,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.clear_depth_stencil(flags, depth, stencil);
    }
}

unsafe extern "system" fn umd_flush(h_dev: D3D10DDI_HDEVICE) {
    if let Some(dev) = get_dev(h_dev) {
        let _ = dev.finish(2000);
    }
}

unsafe extern "system" fn umd_dispatch(
    h_dev: D3D10DDI_HDEVICE,
    x: UINT,
    y: UINT,
    z: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        dev.dispatch(x, y, z);
    }
}

unsafe extern "system" fn umd_query_get_data(
    h_dev: D3D10DDI_HDEVICE,
    _h_query: D3D10DDI_HQUERY,
    data: PVOID,
    data_size: UINT,
    _flags: UINT,
) {
    if let Some(dev) = get_dev(h_dev) {
        let _ = dev.finish(2000);
    }
    if !data.is_null() && data_size > 0 {
        core::ptr::write_bytes(data as *mut u8, 0, data_size as usize);
        if data_size >= 4 {
            *(data as *mut u32) = 1; // Event query signaled
        }
    }
}

unsafe extern "system" fn umd_noop_zero() -> usize {
    0
}

unsafe extern "system" fn umd_check_format_support(
    _h_dev: D3D10DDI_HDEVICE,
    format: UINT,
    p_caps: *mut UINT,
) {
    if p_caps.is_null() {
        return;
    }
    let dxgi_fmt = DxgiFormat::from_u32(format);
    let pipe_fmt = dxgi_fmt.to_pipe_format();
    if pipe_fmt == PipeFormat::None {
        *p_caps = 0;
        return;
    }
    let mut caps = 0u32;
    match dxgi_fmt {
        DxgiFormat::B8G8R8A8Unorm
        | DxgiFormat::B8G8R8X8Unorm
        | DxgiFormat::B8G8R8A8UnormSrgb
        | DxgiFormat::B8G8R8X8UnormSrgb
        | DxgiFormat::R8G8B8A8Unorm
        | DxgiFormat::R8G8B8A8UnormSrgb
        | DxgiFormat::R16G16B16A16Float
        | DxgiFormat::R32G32B32A32Float
        | DxgiFormat::R32G32Float
        | DxgiFormat::R32Float
        | DxgiFormat::R16G16Float
        | DxgiFormat::R16Float
        | DxgiFormat::R10G10B10A2Unorm
        | DxgiFormat::R11G11B10Float
        | DxgiFormat::R8G8Unorm
        | DxgiFormat::R8Unorm
        | DxgiFormat::A8Unorm
        | DxgiFormat::B5G6R5Unorm
        | DxgiFormat::B5G5R5A1Unorm => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE
                | D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET
                | D3D10_DDI_FORMAT_SUPPORT_BLENDABLE;
        }
        DxgiFormat::R32G32B32A32Uint
        | DxgiFormat::R32G32B32A32Sint
        | DxgiFormat::R16G16B16A16Uint
        | DxgiFormat::R32G32Uint
        | DxgiFormat::R32G32Sint
        | DxgiFormat::R8G8B8A8Uint
        | DxgiFormat::R16G16Uint
        | DxgiFormat::R32Uint
        | DxgiFormat::R32Sint
        | DxgiFormat::R8G8Uint
        | DxgiFormat::R16Uint
        | DxgiFormat::R8Uint => {
            caps = D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET;
        }
        DxgiFormat::Bc1Unorm
        | DxgiFormat::Bc2Unorm
        | DxgiFormat::Bc3Unorm
        | DxgiFormat::Bc7Unorm
        | DxgiFormat::Bc7UnormSrgb
        | DxgiFormat::R32G32B32Float => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE;
        }
        DxgiFormat::D32Float
        | DxgiFormat::D24UnormS8Uint
        | DxgiFormat::D16Unorm
        | DxgiFormat::D32FloatS8X24Uint => {
            caps = 0; // Depth formats are supported via D3D11 mandatory table, not blendable RT
        }
        _ => {}
    }
    *p_caps = caps;
}

unsafe extern "system" fn umd_check_msaa_levels(
    _h_dev: D3D10DDI_HDEVICE,
    _format: UINT,
    sample_count: UINT,
    p_levels: *mut UINT,
) {
    if !p_levels.is_null() {
        *p_levels = if sample_count <= 1 { 1 } else { 0 };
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
