//! Direct3D 11 WDDM User-Mode Display Driver (UMD) translating D3D11 DDI calls into VirGL 3D.

use std::collections::BTreeMap;
use std::mem::size_of;

use virtio_gpu_proto::format::{
    DxgiFormat, PipeBindFlags, PipeClearFlags, PipeFormat, PipePrimType, PipeShaderType,
    PipeTextureTarget,
};
use virtio_gpu_proto::gpu::capset;
use virtio_gpu_proto::virgl::{
    VirglBlendState, VirglDrawVbo, VirglDsaState, VirglEncoder, VirglObjectType,
    VirglRasterizerState, VirglScissor, VirglVertexBuffer, VirglVertexElement, VirglViewport,
};
use wddm_sys::nt::{DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, HRESULT, PVOID, RECT, SIZE_T, S_OK, UINT};
use wddm_sys::umd::*;

use crate::dxbc_to_tgsi::{translate_dxbc_to_tgsi, ShaderTranslateError};
use crate::transport::{
    escape_create_context, escape_create_resource_3d, escape_destroy_context,
    escape_destroy_resource, escape_submit_3d, escape_wait_fence, D3dkmtTransport,
    EscapeTransport, WddmCallbackTransport,
};

/// UMD Adapter state created in `OpenAdapter10_2`.
pub struct UmdAdapter {
    pub h_rt_adapter: D3D10DDI_HRTADAPTER,
    pub interface_version: u32,
    pub runtime_version: u32,
    pub callbacks: *const D3DDDI_ADAPTERCALLBACKS,
}

/// D3D11 Device context translating D3D11 commands into VirGL command streams.
pub struct UmdDevice {
    pub transport: Box<dyn EscapeTransport>,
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

    fn alloc_handle(&mut self) -> u32 {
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
        self.encoder
            .create_surface(handle, res_id, format.to_pipe_format(), 0, 0, 0);
        self.surfaces.insert(handle, res_id);
        handle
    }

    /// Translates a DXBC SM4/SM5 shader blob to Gallium TGSI and encodes `VIRGL_OBJECT_SHADER`.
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
// Official WDDM D3D10.2 / D3D11 UMD FFI Callback Entry Points
// ---------------------------------------------------------------------------

pub unsafe fn open_adapter_10_2(args: *mut D3D10DDIARG_OPENADAPTER) -> HRESULT {
    if args.is_null() || (*args).pAdapterFuncs_2.is_null() {
        return E_INVALIDARG;
    }

    // When invoked by the real Windows D3D11/DXGI runtime (`pAdapterCallbacks != NULL`),
    // verify that:
    //   1. The host VirtIO-GPU actually exposes 3D VirGL (`VIRTIO_GPU_F_VIRGL`), and
    //   2. Experimental D3D11 desktop composition is explicitly enabled (`VIOGPU_ENABLE_D3D11_UMD=1`).
    // Otherwise return `DXGI_ERROR_UNSUPPORTED` so `dwm.exe`, `LogonUI.exe`, and RDP cleanly
    // fall back to WARP instead of failing desktop composition (black screen).
    if !(*args).pAdapterCallbacks.is_null() {
        let opt_in = std::env::var("VIOGPU_ENABLE_D3D11_UMD")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !opt_in {
            return DXGI_ERROR_UNSUPPORTED;
        }
        let has_virgl = D3dkmtTransport::open_first_viogpu()
            .map(|(_, caps)| (caps.cap_flags & viogpu_abi::adapter_cap_flags::VIRGL_3D) != 0)
            .unwrap_or(false);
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
    if !q.pData.is_null() && q.DataSize > 0 {
        core::ptr::write_bytes(q.pData as *mut u8, 0, q.DataSize as usize);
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
    _adapter: D3D10DDI_HADAPTER,
    args: *mut D3D10DDIARG_CREATEDEVICE,
) -> HRESULT {
    if args.is_null() || (*args).hDrvDevice.pDrvPrivate.is_null() || (*args).p11DeviceFuncs.is_null()
    {
        return E_INVALIDARG;
    }

    let transport = Box::new(WddmCallbackTransport::new(
        (*args).hRTDevice.handle,
        (*args).pKTCallbacks,
    ));

    let dev = match UmdDevice::new(transport) {
        Ok(d) => Box::new(d),
        Err(_) => {
            // Fall back to an offline device context (ctx_id = 0) if runtime callbacks are stubbed
            Box::new(UmdDevice {
                transport: Box::new(WddmCallbackTransport::new(
                    (*args).hRTDevice.handle,
                    (*args).pKTCallbacks,
                )),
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

    let slot = (*args).hDrvDevice.pDrvPrivate as *mut *mut UmdDevice;
    *slot = Box::into_raw(dev);

    let f = &mut *(*args).p11DeviceFuncs;
    // Populate every slot with a safe no-op default first so CFG / d3d11.dll never dereferences NULL.
    let slots = core::slice::from_raw_parts_mut(
        (f as *mut D3D11DDI_DEVICEFUNCS) as *mut PVOID,
        size_of::<D3D11DDI_DEVICEFUNCS>() / size_of::<PVOID>(),
    );
    for slot in slots.iter_mut() {
        *slot = umd_noop_void as PVOID;
    }
    f.pfnCalcPrivateResourceSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateOpenedResourceSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateShaderResourceViewSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateRenderTargetViewSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateDepthStencilViewSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateElementLayoutSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateBlendStateSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateDepthStencilStateSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateRasterizerStateSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateShaderSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateGeometryShaderWithStreamOutput = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateSamplerSize = umd_calc_small_size as PVOID;
    f.pfnCalcPrivateQuerySize = umd_calc_small_size as PVOID;
    f.pfnCheckFormatSupport = umd_check_format_support as PVOID;
    f.pfnCheckMultisampleQualityLevels = umd_check_msaa_levels as PVOID;

    f.pfnPsSetShader = Some(umd_ps_set_shader);
    f.pfnVsSetShader = Some(umd_vs_set_shader);
    f.pfnDrawIndexed = Some(umd_draw_indexed);
    f.pfnDraw = Some(umd_draw);
    f.pfnDrawIndexedInstanced = Some(umd_draw_indexed_instanced);
    f.pfnDrawInstanced = Some(umd_draw_instanced);
    f.pfnIaSetInputLayout = Some(umd_ia_set_input_layout);
    f.pfnIaSetVertexBuffers = Some(umd_ia_set_vertex_buffers);
    f.pfnIaSetIndexBuffer = Some(umd_ia_set_index_buffer);
    f.pfnIaSetTopology = Some(umd_ia_set_topology);
    f.pfnSetBlendState = Some(umd_set_blend_state);
    f.pfnSetDepthStencilState = Some(umd_set_depth_stencil_state);
    f.pfnSetRasterizerState = Some(umd_set_rasterizer_state);
    f.pfnSetViewports = Some(umd_set_viewports);
    f.pfnSetScissorRects = Some(umd_set_scissor_rects);
    f.pfnClearRenderTargetView = Some(umd_clear_rtv);
    f.pfnClearDepthStencilView = Some(umd_clear_dsv);
    f.pfnFlush = Some(umd_flush);
    f.pfnDispatch = Some(umd_dispatch);
    f.pfnDestroyDevice = Some(umd_destroy_device);

    S_OK
}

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

unsafe extern "system" fn umd_vs_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder
            .bind_shader(h_shader.pDrvPrivate as usize as u32, PipeShaderType::Vertex);
    }
}

unsafe extern "system" fn umd_ps_set_shader(h_dev: D3D10DDI_HDEVICE, h_shader: D3D10DDI_HSHADER) {
    if let Some(dev) = get_dev(h_dev) {
        dev.encoder
            .bind_shader(h_shader.pDrvPrivate as usize as u32, PipeShaderType::Fragment);
    }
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
            h_layout.pDrvPrivate as usize as u32,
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
            vbs.push(VirglVertexBuffer {
                stride: *strides.add(i),
                offset: *offsets.add(i),
                res_handle: (*buffers.add(i)).pDrvPrivate as usize as u32,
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
        dev.current_index_size = index_size;
        dev.encoder
            .set_index_buffer(h_buf.pDrvPrivate as usize as u32, index_size, offset);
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
        dev.encoder
            .bind_object(VirglObjectType::Blend, h_blend.pDrvPrivate as usize as u32);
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
            .bind_object(VirglObjectType::Dsa, h_dsa.pDrvPrivate as usize as u32);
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
            h_rs.pDrvPrivate as usize as u32,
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
        let _ = dev.flush();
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

unsafe extern "system" fn umd_noop_void() {}

unsafe extern "system" fn umd_calc_small_size(_h_dev: D3D10DDI_HDEVICE, _arg: PVOID) -> SIZE_T {
    size_of::<u64>()
}

unsafe extern "system" fn umd_check_format_support(
    _h_dev: D3D10DDI_HDEVICE,
    _format: UINT,
    p_caps: *mut UINT,
) {
    if !p_caps.is_null() {
        *p_caps = 0;
    }
}

unsafe extern "system" fn umd_check_msaa_levels(
    _h_dev: D3D10DDI_HDEVICE,
    _format: UINT,
    _sample_count: UINT,
    p_levels: *mut UINT,
) {
    if !p_levels.is_null() {
        *p_levels = 0;
    }
}

unsafe extern "system" fn umd_destroy_device(h_dev: D3D10DDI_HDEVICE) {
    if h_dev.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_dev.pDrvPrivate as *mut *mut UmdDevice;
    if !(*slot).is_null() {
        let _ = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
    }
}

/// Convenience helper re-exporting pipe bind flags for callers.
pub fn default_render_target_bind_flags() -> u32 {
    PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::SCANOUT
}
