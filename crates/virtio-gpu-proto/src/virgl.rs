//! VirGL 3D command stream encoder and decoder matching `virgl_protocol.h`.
//!
//! Encodes Gallium3D pipeline objects, state changes, TGSI shaders, draws, blits,
//! clears, transfers, and compute dispatches into 32-bit DWORD streams for
//! `VIRTIO_GPU_CMD_SUBMIT_3D`.

#[cfg(any(feature = "alloc", test))]
use alloc::vec::Vec;

use crate::format::{
    PipeBlendFactor, PipeBlendFunc, PipeCompareFunc, PipeCullFace, PipeFormat, PipePolygonMode,
    PipePrimType, PipeShaderType, PipeStencilOp, PipeTexFilter, PipeTexMipFilter, PipeTexWrap,
    PipeTextureTarget,
};

/// Maximum render target blend entries in a VirGL blend state packet.
pub const VIRGL_MAX_COLOR_BUFS: usize = 8;

/// VirGL object types (`enum virgl_object_type`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirglObjectType {
    Null = 0,
    Blend = 1,
    Rasterizer = 2,
    Dsa = 3,
    Shader = 4,
    VertexElements = 5,
    SamplerView = 6,
    SamplerState = 7,
    Surface = 8,
    Query = 9,
    StreamoutTarget = 10,
    MsaaSurface = 11,
}

impl VirglObjectType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Null),
            1 => Some(Self::Blend),
            2 => Some(Self::Rasterizer),
            3 => Some(Self::Dsa),
            4 => Some(Self::Shader),
            5 => Some(Self::VertexElements),
            6 => Some(Self::SamplerView),
            7 => Some(Self::SamplerState),
            8 => Some(Self::Surface),
            9 => Some(Self::Query),
            10 => Some(Self::StreamoutTarget),
            11 => Some(Self::MsaaSurface),
            _ => None,
        }
    }
}

/// VirGL context command opcodes (`enum virgl_context_cmd`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirglCmd {
    Nop = 0,
    CreateObject = 1,
    BindObject = 2,
    DestroyObject = 3,
    SetViewportState = 4,
    SetFramebufferState = 5,
    SetVertexBuffers = 6,
    Clear = 7,
    DrawVbo = 8,
    ResourceInlineWrite = 9,
    SetSamplerViews = 10,
    SetIndexBuffer = 11,
    SetConstantBuffer = 12,
    SetStencilRef = 13,
    SetBlendColor = 14,
    SetScissorState = 15,
    Blit = 16,
    ResourceCopyRegion = 17,
    BindSamplerStates = 18,
    BeginQuery = 19,
    EndQuery = 20,
    GetQueryResult = 21,
    SetPolygonStipple = 22,
    SetClipState = 23,
    SetSampleMask = 24,
    SetStreamoutTargets = 25,
    SetRenderCondition = 26,
    SetUniformBuffer = 27,
    SetSubCtx = 28,
    CreateSubCtx = 29,
    DestroySubCtx = 30,
    BindShader = 31,
    SetTessState = 32,
    SetMinSamples = 33,
    SetShaderBuffers = 34,
    SetShaderImages = 35,
    MemoryBarrier = 36,
    LaunchGrid = 37,
    SetFramebufferStateNoAttach = 38,
    TextureBarrier = 39,
    SetAtomicBuffers = 40,
    SetDebugFlags = 41,
    GetQueryResultQbo = 42,
    Transfer3d = 43,
    EndTransfers = 44,
    CopyTransfer3d = 45,
    SetTweaks = 46,
    ClearTexture = 47,
    PipeResourceCreate = 48,
    PipeResourceSetType = 49,
    GetMemoryInfo = 50,
    SendStringMarker = 51,
    LinkShader = 52,
    ClearSurface = 62,
}

impl VirglCmd {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Nop),
            1 => Some(Self::CreateObject),
            2 => Some(Self::BindObject),
            3 => Some(Self::DestroyObject),
            4 => Some(Self::SetViewportState),
            5 => Some(Self::SetFramebufferState),
            6 => Some(Self::SetVertexBuffers),
            7 => Some(Self::Clear),
            8 => Some(Self::DrawVbo),
            9 => Some(Self::ResourceInlineWrite),
            10 => Some(Self::SetSamplerViews),
            11 => Some(Self::SetIndexBuffer),
            12 => Some(Self::SetConstantBuffer),
            13 => Some(Self::SetStencilRef),
            14 => Some(Self::SetBlendColor),
            15 => Some(Self::SetScissorState),
            16 => Some(Self::Blit),
            17 => Some(Self::ResourceCopyRegion),
            18 => Some(Self::BindSamplerStates),
            19 => Some(Self::BeginQuery),
            20 => Some(Self::EndQuery),
            21 => Some(Self::GetQueryResult),
            22 => Some(Self::SetPolygonStipple),
            23 => Some(Self::SetClipState),
            24 => Some(Self::SetSampleMask),
            25 => Some(Self::SetStreamoutTargets),
            26 => Some(Self::SetRenderCondition),
            27 => Some(Self::SetUniformBuffer),
            28 => Some(Self::SetSubCtx),
            29 => Some(Self::CreateSubCtx),
            30 => Some(Self::DestroySubCtx),
            31 => Some(Self::BindShader),
            32 => Some(Self::SetTessState),
            33 => Some(Self::SetMinSamples),
            34 => Some(Self::SetShaderBuffers),
            35 => Some(Self::SetShaderImages),
            36 => Some(Self::MemoryBarrier),
            37 => Some(Self::LaunchGrid),
            38 => Some(Self::SetFramebufferStateNoAttach),
            39 => Some(Self::TextureBarrier),
            40 => Some(Self::SetAtomicBuffers),
            41 => Some(Self::SetDebugFlags),
            42 => Some(Self::GetQueryResultQbo),
            43 => Some(Self::Transfer3d),
            44 => Some(Self::EndTransfers),
            45 => Some(Self::CopyTransfer3d),
            46 => Some(Self::SetTweaks),
            47 => Some(Self::ClearTexture),
            48 => Some(Self::PipeResourceCreate),
            49 => Some(Self::PipeResourceSetType),
            50 => Some(Self::GetMemoryInfo),
            51 => Some(Self::SendStringMarker),
            52 => Some(Self::LinkShader),
            62 => Some(Self::ClearSurface),
            _ => None,
        }
    }
}

/// Packs a VirGL command header word: `cmd | (obj << 8) | (len << 16)`.
#[inline]
pub const fn virgl_cmd0(cmd: VirglCmd, obj: VirglObjectType, payload_dwords: u16) -> u32 {
    (cmd as u32) | ((obj as u32) << 8) | ((payload_dwords as u32) << 16)
}

/// Unpacks a VirGL command header word into `(cmd_raw, obj_raw, payload_dwords)`.
#[inline]
pub const fn virgl_unpack_cmd0(word: u32) -> (u8, u8, u16) {
    (
        (word & 0xff) as u8,
        ((word >> 8) & 0xff) as u8,
        ((word >> 16) & 0xffff) as u16,
    )
}

/// Per-render-target blend configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglRtBlendState {
    pub blend_enable: bool,
    pub rgb_func: PipeBlendFunc,
    pub rgb_src_factor: PipeBlendFactor,
    pub rgb_dst_factor: PipeBlendFactor,
    pub alpha_func: PipeBlendFunc,
    pub alpha_src_factor: PipeBlendFactor,
    pub alpha_dst_factor: PipeBlendFactor,
    pub colormask: u8,
}

impl Default for VirglRtBlendState {
    fn default() -> Self {
        Self {
            blend_enable: false,
            rgb_func: PipeBlendFunc::Add,
            rgb_src_factor: PipeBlendFactor::One,
            rgb_dst_factor: PipeBlendFactor::Zero,
            alpha_func: PipeBlendFunc::Add,
            alpha_src_factor: PipeBlendFactor::One,
            alpha_dst_factor: PipeBlendFactor::Zero,
            colormask: 0x0f,
        }
    }
}

/// Blend state object parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct VirglBlendState {
    pub independent_blend_enable: bool,
    pub logicop_enable: bool,
    pub dither: bool,
    pub alpha_to_coverage: bool,
    pub alpha_to_one: bool,
    pub logicop_func: u8,
    pub rt: [VirglRtBlendState; VIRGL_MAX_COLOR_BUFS],
}

/// Rasterizer state object parameters.
#[derive(Debug, Clone, Copy)]
pub struct VirglRasterizerState {
    pub flatshade: bool,
    pub depth_clip: bool,
    pub clip_halfz: bool,
    pub rasterizer_discard: bool,
    pub cull_face: PipeCullFace,
    pub fill_front: PipePolygonMode,
    pub fill_back: PipePolygonMode,
    pub scissor: bool,
    pub front_ccw: bool,
    pub multisample: bool,
    pub half_pixel_center: bool,
    pub clip_plane_enable: u8,
    pub point_size: f32,
    pub line_width: f32,
    pub offset_units: f32,
    pub offset_scale: f32,
    pub offset_clamp: f32,
}

impl Default for VirglRasterizerState {
    fn default() -> Self {
        Self {
            flatshade: false,
            depth_clip: true,
            clip_halfz: true, // D3D11 clip space Z is [0, 1]
            rasterizer_discard: false,
            cull_face: PipeCullFace::Back,
            fill_front: PipePolygonMode::Fill,
            fill_back: PipePolygonMode::Fill,
            scissor: false,
            front_ccw: false,
            multisample: false,
            half_pixel_center: true,
            clip_plane_enable: 0,
            point_size: 1.0,
            line_width: 1.0,
            offset_units: 0.0,
            offset_scale: 0.0,
            offset_clamp: 0.0,
        }
    }
}

/// Stencil face configuration.
#[derive(Debug, Clone, Copy)]
pub struct VirglStencilFace {
    pub enabled: bool,
    pub func: PipeCompareFunc,
    pub fail_op: PipeStencilOp,
    pub zpass_op: PipeStencilOp,
    pub zfail_op: PipeStencilOp,
    pub valuemask: u8,
    pub writemask: u8,
}

impl Default for VirglStencilFace {
    fn default() -> Self {
        Self {
            enabled: false,
            func: PipeCompareFunc::Always,
            fail_op: PipeStencilOp::Keep,
            zpass_op: PipeStencilOp::Keep,
            zfail_op: PipeStencilOp::Keep,
            valuemask: 0xff,
            writemask: 0xff,
        }
    }
}

/// Depth-Stencil-Alpha (DSA) state object parameters.
#[derive(Debug, Clone, Copy)]
pub struct VirglDsaState {
    pub depth_enabled: bool,
    pub depth_writemask: bool,
    pub depth_func: PipeCompareFunc,
    pub alpha_enabled: bool,
    pub alpha_func: PipeCompareFunc,
    pub alpha_ref: f32,
    pub stencil_front: VirglStencilFace,
    pub stencil_back: VirglStencilFace,
}

impl Default for VirglDsaState {
    fn default() -> Self {
        Self {
            depth_enabled: false,
            depth_writemask: false,
            depth_func: PipeCompareFunc::Less,
            alpha_enabled: false,
            alpha_func: PipeCompareFunc::Always,
            alpha_ref: 0.0,
            stencil_front: VirglStencilFace::default(),
            stencil_back: VirglStencilFace::default(),
        }
    }
}

/// Single vertex input element descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglVertexElement {
    pub src_offset: u32,
    pub instance_divisor: u32,
    pub vertex_buffer_index: u32,
    pub src_format: PipeFormat,
}

/// Vertex buffer binding entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglVertexBuffer {
    pub stride: u32,
    pub offset: u32,
    pub res_handle: u32,
}

/// Viewport state (Gallium scale + translate form).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirglViewport {
    pub scale: [f32; 3],
    pub translate: [f32; 3],
}

impl VirglViewport {
    /// Converts a D3D11 viewport `(x, y, width, height, min_depth, max_depth)` into Gallium scale+translate.
    pub fn from_d3d11(
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        min_depth: f32,
        max_depth: f32,
    ) -> Self {
        let half_w = width * 0.5;
        let half_h = height * 0.5;
        Self {
            scale: [half_w, -half_h, max_depth - min_depth],
            translate: [x + half_w, y + half_h, min_depth],
        }
    }
}

/// Scissor rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglScissor {
    pub minx: u16,
    pub miny: u16,
    pub maxx: u16,
    pub maxy: u16,
}

/// Sampler state parameters.
#[derive(Debug, Clone, Copy)]
pub struct VirglSamplerState {
    pub wrap_s: PipeTexWrap,
    pub wrap_t: PipeTexWrap,
    pub wrap_r: PipeTexWrap,
    pub min_img_filter: PipeTexFilter,
    pub min_mip_filter: PipeTexMipFilter,
    pub mag_img_filter: PipeTexFilter,
    pub compare_mode: bool,
    pub compare_func: PipeCompareFunc,
    pub seamless_cube_map: bool,
    pub max_anisotropy: u8,
    pub lod_bias: f32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub border_color: [f32; 4],
}

impl Default for VirglSamplerState {
    fn default() -> Self {
        Self {
            wrap_s: PipeTexWrap::ClampToEdge,
            wrap_t: PipeTexWrap::ClampToEdge,
            wrap_r: PipeTexWrap::ClampToEdge,
            min_img_filter: PipeTexFilter::Linear,
            min_mip_filter: PipeTexMipFilter::None,
            mag_img_filter: PipeTexFilter::Linear,
            compare_mode: false,
            compare_func: PipeCompareFunc::Never,
            seamless_cube_map: true,
            max_anisotropy: 0,
            lod_bias: 0.0,
            min_lod: 0.0,
            max_lod: 1000.0,
            border_color: [0.0; 4],
        }
    }
}

/// Draw VBO parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglDrawVbo {
    pub start: u32,
    pub count: u32,
    pub mode: PipePrimType,
    pub indexed: bool,
    pub instance_count: u32,
    pub index_bias: i32,
    pub start_instance: u32,
    pub primitive_restart: bool,
    pub restart_index: u32,
    pub min_index: u32,
    pub max_index: u32,
    pub count_from_so: u32,
    pub vertices_per_patch: u32,
}

impl Default for VirglDrawVbo {
    fn default() -> Self {
        Self {
            start: 0,
            count: 0,
            mode: PipePrimType::Triangles,
            indexed: false,
            instance_count: 1,
            index_bias: 0,
            start_instance: 0,
            primitive_restart: false,
            restart_index: 0,
            min_index: 0,
            max_index: u32::MAX,
            count_from_so: 0,
            vertices_per_patch: 0,
        }
    }
}

/// Shader storage buffer binding entry (`VIRGL_CCMD_SET_SHADER_BUFFERS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirglShaderBuffer {
    pub offset: u32,
    pub length: u32,
    pub res_handle: u32,
}

/// Shader image / UAV binding entry (`VIRGL_CCMD_SET_SHADER_IMAGES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglShaderImage {
    pub format: PipeFormat,
    pub access: u32,
    pub layer_offset: u32,
    pub level_size: u32,
    pub res_handle: u32,
}

/// 3D Blit parameters (`VIRGL_CCMD_BLIT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirglBlitInfo {
    pub mask: u8,
    pub filter: PipeTexFilter,
    pub scissor_enable: bool,
    pub alpha_blend: bool,
    pub scissor: VirglScissor,
    pub dst_res_handle: u32,
    pub dst_level: u32,
    pub dst_format: PipeFormat,
    pub dst_x: u32,
    pub dst_y: u32,
    pub dst_z: u32,
    pub dst_w: u32,
    pub dst_h: u32,
    pub dst_d: u32,
    pub src_res_handle: u32,
    pub src_level: u32,
    pub src_format: PipeFormat,
    pub src_x: u32,
    pub src_y: u32,
    pub src_z: u32,
    pub src_w: u32,
    pub src_h: u32,
    pub src_d: u32,
}

/// VirGL command stream builder producing 32-bit DWORD packets for `VIRTIO_GPU_CMD_SUBMIT_3D`.
#[cfg(any(feature = "alloc", test))]
#[derive(Debug, Clone, Default)]
pub struct VirglEncoder {
    dwords: Vec<u32>,
}

#[cfg(any(feature = "alloc", test))]
impl VirglEncoder {
    pub fn new() -> Self {
        Self { dwords: Vec::new() }
    }

    pub fn with_capacity(dwords: usize) -> Self {
        Self {
            dwords: Vec::with_capacity(dwords),
        }
    }

    #[inline]
    pub fn clear_buffer(&mut self) {
        self.dwords.clear();
    }

    /// Swaps the internal DWORD buffer with `other` in O(1) without allocating or copying.
    #[inline]
    pub fn swap_dwords(&mut self, other: &mut Vec<u32>) {
        core::mem::swap(&mut self.dwords, other);
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.dwords.is_empty()
    }

    #[inline]
    pub fn len_dwords(&self) -> usize {
        self.dwords.len()
    }

    #[inline]
    pub fn len_bytes(&self) -> usize {
        self.dwords.len() * 4
    }

    #[inline]
    pub fn as_dwords(&self) -> &[u32] {
        &self.dwords
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let byte_len = self.dwords.len() * 4;
        let mut out = Vec::with_capacity(byte_len);
        #[cfg(target_endian = "little")]
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.dwords.as_ptr() as *const u8,
                out.as_mut_ptr(),
                byte_len,
            );
            out.set_len(byte_len);
        }
        #[cfg(not(target_endian = "little"))]
        for &w in &self.dwords {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    /// Appends arbitrary bytes packed as little-endian 32-bit DWORDs (zero-padded to 4 bytes).
    #[inline]
    fn push_bytes_le_padded(&mut self, data: &[u8]) {
        let full_dwords = data.len() / 4;
        let rem = data.len() & 3;
        let total_dwords = full_dwords + usize::from(rem != 0);
        self.dwords.reserve(total_dwords);

        #[cfg(target_endian = "little")]
        unsafe {
            let start = self.dwords.len();
            if full_dwords > 0 {
                core::ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    self.dwords.as_mut_ptr().add(start) as *mut u8,
                    full_dwords * 4,
                );
                self.dwords.set_len(start + full_dwords);
            }
            if rem != 0 {
                let mut tail = [0u8; 4];
                tail[..rem].copy_from_slice(&data[full_dwords * 4..]);
                self.dwords.push(u32::from_le_bytes(tail));
            }
        }
        #[cfg(not(target_endian = "little"))]
        {
            let chunks = data.chunks_exact(4);
            let rem_slice = chunks.remainder();
            for c in chunks {
                self.dwords
                    .push(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
            if !rem_slice.is_empty() {
                let mut tail = [0u8; 4];
                tail[..rem_slice.len()].copy_from_slice(rem_slice);
                self.dwords.push(u32::from_le_bytes(tail));
            }
        }
    }

    pub fn push_raw_dword(&mut self, word: u32) {
        self.dwords.push(word);
    }

    pub fn push_nop(&mut self) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::Nop, VirglObjectType::Null, 0));
    }

    /// `VIRGL_CCMD_CREATE_SUB_CTX`
    pub fn create_sub_ctx(&mut self, sub_ctx_id: u32) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::CreateSubCtx, VirglObjectType::Null, 1));
        self.dwords.push(sub_ctx_id);
    }

    /// `VIRGL_CCMD_SET_SUB_CTX`
    pub fn set_sub_ctx(&mut self, sub_ctx_id: u32) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::SetSubCtx, VirglObjectType::Null, 1));
        self.dwords.push(sub_ctx_id);
    }

    /// `VIRGL_CCMD_DESTROY_SUB_CTX`
    pub fn destroy_sub_ctx(&mut self, sub_ctx_id: u32) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::DestroySubCtx,
            VirglObjectType::Null,
            1,
        ));
        self.dwords.push(sub_ctx_id);
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_BLEND`)
    pub fn create_blend(&mut self, handle: u32, state: &VirglBlendState) {
        let s0 = (u32::from(state.independent_blend_enable) & 0x1)
            | ((u32::from(state.logicop_enable) & 0x1) << 1)
            | ((u32::from(state.dither) & 0x1) << 2)
            | ((u32::from(state.alpha_to_coverage) & 0x1) << 3)
            | ((u32::from(state.alpha_to_one) & 0x1) << 4);
        let s1 = (state.logicop_func as u32) & 0x0f;

        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::Blend,
            (VIRGL_MAX_COLOR_BUFS + 3) as u16,
        ));
        self.dwords.push(handle);
        self.dwords.push(s0);
        self.dwords.push(s1);
        for rt in &state.rt {
            let s2 = (u32::from(rt.blend_enable) & 0x1)
                | (((rt.rgb_func as u32) & 0x7) << 1)
                | (((rt.rgb_src_factor as u32) & 0x1f) << 4)
                | (((rt.rgb_dst_factor as u32) & 0x1f) << 9)
                | (((rt.alpha_func as u32) & 0x7) << 14)
                | (((rt.alpha_src_factor as u32) & 0x1f) << 17)
                | (((rt.alpha_dst_factor as u32) & 0x1f) << 22)
                | (((rt.colormask as u32) & 0xf) << 27);
            self.dwords.push(s2);
        }
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_RASTERIZER`)
    pub fn create_rasterizer(&mut self, handle: u32, state: &VirglRasterizerState) {
        let s0 = (u32::from(state.flatshade) & 0x1)
            | ((u32::from(state.depth_clip) & 0x1) << 1)
            | ((u32::from(state.clip_halfz) & 0x1) << 2)
            | ((u32::from(state.rasterizer_discard) & 0x1) << 3)
            | (((state.cull_face as u32) & 0x3) << 8)
            | (((state.fill_front as u32) & 0x3) << 10)
            | (((state.fill_back as u32) & 0x3) << 12)
            | ((u32::from(state.scissor) & 0x1) << 14)
            | ((u32::from(state.front_ccw) & 0x1) << 15)
            | ((u32::from(state.multisample) & 0x1) << 25)
            | ((u32::from(state.half_pixel_center) & 0x1) << 29);

        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::Rasterizer,
            9,
        ));
        self.dwords.push(handle);
        self.dwords.push(s0);
        self.dwords.push(state.point_size.to_bits());
        self.dwords.push(0); // sprite_coord_enable
        // VIRGL_OBJ_RS_S3_CLIP_PLANE_ENABLE(x) = (((x) & 0xff) << 24)
        self.dwords.push((state.clip_plane_enable as u32) << 24);
        self.dwords.push(state.line_width.to_bits());
        self.dwords.push(state.offset_units.to_bits());
        self.dwords.push(state.offset_scale.to_bits());
        self.dwords.push(state.offset_clamp.to_bits());
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_DSA`)
    pub fn create_dsa(&mut self, handle: u32, state: &VirglDsaState) {
        let s0 = (u32::from(state.depth_enabled) & 0x1)
            | ((u32::from(state.depth_writemask) & 0x1) << 1)
            | (((state.depth_func as u32) & 0x7) << 2)
            | ((u32::from(state.alpha_enabled) & 0x1) << 8)
            | (((state.alpha_func as u32) & 0x7) << 9);

        let pack_stencil = |st: &VirglStencilFace| -> u32 {
            (u32::from(st.enabled) & 0x1)
                | (((st.func as u32) & 0x7) << 1)
                | (((st.fail_op as u32) & 0x7) << 4)
                | (((st.zpass_op as u32) & 0x7) << 7)
                | (((st.zfail_op as u32) & 0x7) << 10)
                | ((st.valuemask as u32) << 13)
                | ((st.writemask as u32) << 21)
        };

        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::Dsa,
            5,
        ));
        self.dwords.push(handle);
        self.dwords.push(s0);
        self.dwords.push(pack_stencil(&state.stencil_front));
        self.dwords.push(pack_stencil(&state.stencil_back));
        self.dwords.push(state.alpha_ref.to_bits());
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SHADER`) with TGSI text body.
    ///
    /// Automatically splits large Direct2D / XAML / game shaders (`> 8192` bytes) into
    /// continuation packets (`VIRGL_OBJ_SHADER_OFFSET_CONT = 0x8000_0000`) matching upstream
    /// `virglrenderer`'s `vrend_decode_create_shader`.
    pub fn create_shader(
        &mut self,
        handle: u32,
        shader_type: PipeShaderType,
        tgsi_text: &str,
        num_tokens: u32,
    ) {
        self.create_shader_with_local_mem(handle, shader_type, tgsi_text, num_tokens, 0);
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SHADER`) with explicit compute shared-memory
    /// size (`req_local_mem` bytes). Upstream `virglrenderer`'s `vrend_decode_create_shader`
    /// reads word 5 (`VIRGL_OBJ_SHADER_SO_NUM_OUTPUTS`) as `req_local_mem` for
    /// `PIPE_SHADER_COMPUTE` and emits `shared uint values[req_local_mem / 4];` in GLSL.
    pub fn create_shader_with_local_mem(
        &mut self,
        handle: u32,
        shader_type: PipeShaderType,
        tgsi_text: &str,
        num_tokens: u32,
        req_local_mem: u32,
    ) {
        const VIRGL_OBJ_SHADER_OFFSET_CONT: u32 = 0x8000_0000;
        const CHUNK_BYTES: usize = 8192;

        let bytes = tgsi_text.as_bytes();
        // Null-terminated total byte length
        let total_bytes = bytes.len() + 1;
        let mut offset = 0usize;
        let so_or_local_mem = if shader_type == PipeShaderType::Compute {
            req_local_mem
        } else {
            0
        };

        while offset < total_bytes {
            let chunk_len = (total_bytes - offset).min(CHUNK_BYTES);
            let text_dwords = chunk_len.div_ceil(4);
            let payload_len = (5 + text_dwords) as u16;
            let offset_word = if offset == 0 {
                total_bytes as u32
            } else {
                VIRGL_OBJ_SHADER_OFFSET_CONT | (offset as u32)
            };

            self.dwords.reserve(6 + text_dwords);
            self.dwords.push(virgl_cmd0(
                VirglCmd::CreateObject,
                VirglObjectType::Shader,
                payload_len,
            ));
            self.dwords.push(handle);
            self.dwords.push(shader_type as u32);
            self.dwords.push(offset_word);
            self.dwords.push(num_tokens);
            self.dwords.push(so_or_local_mem);

            let slice_end = (offset + chunk_len).min(bytes.len());
            if offset < bytes.len() {
                self.push_bytes_le_padded(&bytes[offset..slice_end]);
            }
            // If this final chunk included the NUL terminator beyond `bytes.len()` and
            // `bytes.len() - offset` was a multiple of 4, push the trailing zero DWORD.
            let pushed_dwords = slice_end.saturating_sub(offset).div_ceil(4);
            for _ in pushed_dwords..text_dwords {
                self.dwords.push(0);
            }

            offset += chunk_len;
        }
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_VERTEX_ELEMENTS`)
    pub fn create_vertex_elements(&mut self, handle: u32, elements: &[VirglVertexElement]) {
        let payload_len = (elements.len() * 4 + 1) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::VertexElements,
            payload_len,
        ));
        self.dwords.push(handle);
        for el in elements {
            self.dwords.push(el.src_offset);
            self.dwords.push(el.instance_divisor);
            self.dwords.push(el.vertex_buffer_index);
            self.dwords.push(el.src_format as u32);
        }
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SURFACE`)
    pub fn create_surface(
        &mut self,
        handle: u32,
        res_handle: u32,
        format: PipeFormat,
        level: u32,
        first_layer: u16,
        last_layer: u16,
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::Surface,
            5,
        ));
        self.dwords.push(handle);
        self.dwords.push(res_handle);
        self.dwords.push(format as u32);
        self.dwords.push(level);
        self.dwords
            .push((first_layer as u32) | ((last_layer as u32) << 16));
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SAMPLER_VIEW`) with explicit `PIPE_TEXTURE_*` target
    /// encoded in bits 24..31 of the format word (`virgl_protocol.h` / `vrend_decode_create_sampler_view`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_sampler_view_with_target(
        &mut self,
        handle: u32,
        res_handle: u32,
        target: PipeTextureTarget,
        format: PipeFormat,
        first_layer: u16,
        last_layer: u16,
        first_level: u8,
        last_level: u8,
        swizzle: [u8; 4],
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::SamplerView,
            6,
        ));
        self.dwords.push(handle);
        self.dwords.push(res_handle);
        self.dwords
            .push(((format as u32) & 0x00FF_FFFF) | (((target as u32) & 0xFF) << 24));
        self.dwords
            .push((first_layer as u32) | ((last_layer as u32) << 16));
        self.dwords
            .push((first_level as u32) | ((last_level as u32) << 8));
        let swiz_word = ((swizzle[0] as u32) & 0x7)
            | (((swizzle[1] as u32) & 0x7) << 3)
            | (((swizzle[2] as u32) & 0x7) << 6)
            | (((swizzle[3] as u32) & 0x7) << 9);
        self.dwords.push(swiz_word);
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SAMPLER_VIEW`)
    pub fn create_sampler_view(
        &mut self,
        handle: u32,
        res_handle: u32,
        format: PipeFormat,
        first_layer: u16,
        last_layer: u16,
        first_level: u8,
        last_level: u8,
        swizzle: [u8; 4],
    ) {
        self.create_sampler_view_with_target(
            handle,
            res_handle,
            PipeTextureTarget::Texture2d,
            format,
            first_layer,
            last_layer,
            first_level,
            last_level,
            swizzle,
        );
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SAMPLER_VIEW`) for `PIPE_BUFFER` resources.
    pub fn create_buffer_sampler_view(
        &mut self,
        handle: u32,
        res_handle: u32,
        format: PipeFormat,
        first_element: u32,
        last_element: u32,
        swizzle: [u8; 4],
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::SamplerView,
            6,
        ));
        self.dwords.push(handle);
        self.dwords.push(res_handle);
        self.dwords.push(format as u32);
        self.dwords.push(first_element);
        self.dwords.push(last_element);
        let swiz_word = ((swizzle[0] as u32) & 0x7)
            | (((swizzle[1] as u32) & 0x7) << 3)
            | (((swizzle[2] as u32) & 0x7) << 6)
            | (((swizzle[3] as u32) & 0x7) << 9);
        self.dwords.push(swiz_word);
    }

    /// `VIRGL_CCMD_CREATE_OBJECT` (`VIRGL_OBJECT_SAMPLER_STATE`)
    pub fn create_sampler_state(&mut self, handle: u32, state: &VirglSamplerState) {
        let s0 = ((state.wrap_s as u32) & 0x7)
            | (((state.wrap_t as u32) & 0x7) << 3)
            | (((state.wrap_r as u32) & 0x7) << 6)
            | (((state.min_img_filter as u32) & 0x1) << 9)
            | (((state.min_mip_filter as u32) & 0x3) << 11)
            | (((state.mag_img_filter as u32) & 0x1) << 13)
            | ((u32::from(state.compare_mode) & 0x1) << 15)
            | (((state.compare_func as u32) & 0x7) << 16)
            | ((u32::from(state.seamless_cube_map) & 0x1) << 19)
            | (((state.max_anisotropy as u32) & 0x1f) << 20);

        self.dwords.push(virgl_cmd0(
            VirglCmd::CreateObject,
            VirglObjectType::SamplerState,
            9,
        ));
        self.dwords.push(handle);
        self.dwords.push(s0);
        self.dwords.push(state.lod_bias.to_bits());
        self.dwords.push(state.min_lod.to_bits());
        self.dwords.push(state.max_lod.to_bits());
        for c in state.border_color {
            self.dwords.push(c.to_bits());
        }
    }

    /// `VIRGL_CCMD_BIND_OBJECT`
    pub fn bind_object(&mut self, obj_type: VirglObjectType, handle: u32) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::BindObject, obj_type, 1));
        self.dwords.push(handle);
    }

    /// `VIRGL_CCMD_BIND_SHADER`
    pub fn bind_shader(&mut self, handle: u32, shader_type: PipeShaderType) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::BindShader, VirglObjectType::Null, 2));
        self.dwords.push(handle);
        self.dwords.push(shader_type as u32);
    }

    /// `VIRGL_CCMD_DESTROY_OBJECT`
    pub fn destroy_object(&mut self, obj_type: VirglObjectType, handle: u32) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::DestroyObject, obj_type, 1));
        self.dwords.push(handle);
    }

    /// `VIRGL_CCMD_SET_VIEWPORT_STATE`
    pub fn set_viewport_state(&mut self, start_slot: u32, viewports: &[VirglViewport]) {
        let payload_len = (1 + viewports.len() * 6) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetViewportState,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(start_slot);
        for vp in viewports {
            for s in vp.scale {
                self.dwords.push(s.to_bits());
            }
            for t in vp.translate {
                self.dwords.push(t.to_bits());
            }
        }
    }

    /// `VIRGL_CCMD_SET_SCISSOR_STATE`
    pub fn set_scissor_state(&mut self, start_slot: u32, scissors: &[VirglScissor]) {
        let payload_len = (1 + scissors.len() * 2) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetScissorState,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(start_slot);
        for sc in scissors {
            self.dwords
                .push((sc.minx as u32) | ((sc.miny as u32) << 16));
            self.dwords
                .push((sc.maxx as u32) | ((sc.maxy as u32) << 16));
        }
    }

    /// `VIRGL_CCMD_SET_FRAMEBUFFER_STATE`
    pub fn set_framebuffer_state(&mut self, zsurf_handle: u32, cbuf_handles: &[u32]) {
        let payload_len = (2 + cbuf_handles.len()) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetFramebufferState,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(cbuf_handles.len() as u32);
        self.dwords.push(zsurf_handle);
        for &h in cbuf_handles {
            self.dwords.push(h);
        }
    }

    /// `VIRGL_CCMD_SET_VERTEX_BUFFERS`
    pub fn set_vertex_buffers(&mut self, buffers: &[VirglVertexBuffer]) {
        let payload_len = (buffers.len() * 3) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetVertexBuffers,
            VirglObjectType::Null,
            payload_len,
        ));
        for vb in buffers {
            self.dwords.push(vb.stride);
            self.dwords.push(vb.offset);
            self.dwords.push(vb.res_handle);
        }
    }

    /// `VIRGL_CCMD_SET_INDEX_BUFFER`
    pub fn set_index_buffer(&mut self, res_handle: u32, index_size: u32, offset: u32) {
        if res_handle == 0 {
            self.dwords.push(virgl_cmd0(
                VirglCmd::SetIndexBuffer,
                VirglObjectType::Null,
                1,
            ));
            self.dwords.push(0);
        } else {
            self.dwords.push(virgl_cmd0(
                VirglCmd::SetIndexBuffer,
                VirglObjectType::Null,
                3,
            ));
            self.dwords.push(res_handle);
            self.dwords.push(index_size);
            self.dwords.push(offset);
        }
    }

    /// `VIRGL_CCMD_SET_CONSTANT_BUFFER` (inline constant data)
    pub fn set_constant_buffer(
        &mut self,
        shader_type: PipeShaderType,
        index: u32,
        data_dwords: &[u32],
    ) {
        let payload_len = (2 + data_dwords.len()) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetConstantBuffer,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(index);
        self.dwords.extend_from_slice(data_dwords);
    }

    /// `VIRGL_CCMD_SET_UNIFORM_BUFFER` (buffer-backed UBO / D3D11 Constant Buffer)
    pub fn set_uniform_buffer(
        &mut self,
        shader_type: PipeShaderType,
        index: u32,
        offset: u32,
        length: u32,
        res_handle: u32,
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetUniformBuffer,
            VirglObjectType::Null,
            5,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(index);
        self.dwords.push(offset);
        self.dwords.push(length);
        self.dwords.push(res_handle);
    }

    /// `VIRGL_CCMD_SET_SAMPLER_VIEWS`
    pub fn set_sampler_views(
        &mut self,
        shader_type: PipeShaderType,
        start_slot: u32,
        view_handles: &[u32],
    ) {
        let payload_len = (2 + view_handles.len()) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetSamplerViews,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(start_slot);
        self.dwords.extend_from_slice(view_handles);
    }

    /// `VIRGL_CCMD_BIND_SAMPLER_STATES`
    pub fn bind_sampler_states(
        &mut self,
        shader_type: PipeShaderType,
        start_slot: u32,
        sampler_handles: &[u32],
    ) {
        let payload_len = (2 + sampler_handles.len()) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::BindSamplerStates,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(start_slot);
        self.dwords.extend_from_slice(sampler_handles);
    }

    /// `VIRGL_CCMD_SET_BLEND_COLOR`
    pub fn set_blend_color(&mut self, rgba: [f32; 4]) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetBlendColor,
            VirglObjectType::Null,
            4,
        ));
        for c in rgba {
            self.dwords.push(c.to_bits());
        }
    }

    /// `VIRGL_CCMD_SET_SAMPLE_MASK`
    pub fn set_sample_mask(&mut self, sample_mask: u32) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetSampleMask,
            VirglObjectType::Null,
            1,
        ));
        self.dwords.push(sample_mask);
    }

    /// `VIRGL_CCMD_SET_STENCIL_REF`
    pub fn set_stencil_ref(&mut self, front: u8, back: u8) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetStencilRef,
            VirglObjectType::Null,
            1,
        ));
        self.dwords.push((front as u32) | ((back as u32) << 8));
    }

    /// `VIRGL_CCMD_CLEAR`
    pub fn clear(&mut self, buffers: u32, color: [f32; 4], depth: f64, stencil: u32) {
        let depth_bits = depth.to_bits();
        self.dwords
            .push(virgl_cmd0(VirglCmd::Clear, VirglObjectType::Null, 8));
        self.dwords.push(buffers);
        for c in color {
            self.dwords.push(c.to_bits());
        }
        self.dwords.push((depth_bits & 0xffff_ffff) as u32);
        self.dwords.push((depth_bits >> 32) as u32);
        self.dwords.push(stencil);
    }

    /// `VIRGL_CCMD_DRAW_VBO`
    pub fn draw_vbo(&mut self, info: &VirglDrawVbo) {
        let payload_len = if info.vertices_per_patch > 0 { 14 } else { 12 };
        self.dwords.push(virgl_cmd0(
            VirglCmd::DrawVbo,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(info.start);
        self.dwords.push(info.count);
        self.dwords.push(info.mode as u32);
        self.dwords.push(u32::from(info.indexed));
        self.dwords.push(info.instance_count);
        self.dwords.push(info.index_bias as u32);
        self.dwords.push(info.start_instance);
        self.dwords.push(u32::from(info.primitive_restart));
        self.dwords.push(info.restart_index);
        self.dwords.push(info.min_index);
        self.dwords.push(info.max_index);
        self.dwords.push(info.count_from_so);
        if info.vertices_per_patch > 0 {
            self.dwords.push(info.vertices_per_patch);
            self.dwords.push(0); // VIRGL_DRAW_VBO_DRAWID
        }
    }

    /// `VIRGL_CCMD_BLIT`
    pub fn blit(&mut self, info: &VirglBlitInfo) {
        let s0 = (info.mask as u32)
            | (((info.filter as u32) & 0x3) << 8)
            | ((u32::from(info.scissor_enable) & 0x1) << 10)
            | ((u32::from(info.alpha_blend) & 0x1) << 12);

        self.dwords
            .push(virgl_cmd0(VirglCmd::Blit, VirglObjectType::Null, 21));
        self.dwords.push(s0);
        self.dwords
            .push((info.scissor.minx as u32) | ((info.scissor.miny as u32) << 16));
        self.dwords
            .push((info.scissor.maxx as u32) | ((info.scissor.maxy as u32) << 16));
        self.dwords.push(info.dst_res_handle);
        self.dwords.push(info.dst_level);
        self.dwords.push(info.dst_format as u32);
        self.dwords.push(info.dst_x);
        self.dwords.push(info.dst_y);
        self.dwords.push(info.dst_z);
        self.dwords.push(info.dst_w);
        self.dwords.push(info.dst_h);
        self.dwords.push(info.dst_d);
        self.dwords.push(info.src_res_handle);
        self.dwords.push(info.src_level);
        self.dwords.push(info.src_format as u32);
        self.dwords.push(info.src_x);
        self.dwords.push(info.src_y);
        self.dwords.push(info.src_z);
        self.dwords.push(info.src_w);
        self.dwords.push(info.src_h);
        self.dwords.push(info.src_d);
    }

    /// `VIRGL_CCMD_RESOURCE_COPY_REGION`
    pub fn resource_copy_region(
        &mut self,
        dst_res_handle: u32,
        dst_level: u32,
        dst_x: u32,
        dst_y: u32,
        dst_z: u32,
        src_res_handle: u32,
        src_level: u32,
        src_x: u32,
        src_y: u32,
        src_z: u32,
        src_w: u32,
        src_h: u32,
        src_d: u32,
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::ResourceCopyRegion,
            VirglObjectType::Null,
            13,
        ));
        self.dwords.push(dst_res_handle);
        self.dwords.push(dst_level);
        self.dwords.push(dst_x);
        self.dwords.push(dst_y);
        self.dwords.push(dst_z);
        self.dwords.push(src_res_handle);
        self.dwords.push(src_level);
        self.dwords.push(src_x);
        self.dwords.push(src_y);
        self.dwords.push(src_z);
        self.dwords.push(src_w);
        self.dwords.push(src_h);
        self.dwords.push(src_d);
    }

    /// `VIRGL_CCMD_RESOURCE_INLINE_WRITE`
    pub fn resource_inline_write(
        &mut self,
        res_handle: u32,
        level: u32,
        usage: u32,
        stride: u32,
        layer_stride: u32,
        x: u32,
        y: u32,
        z: u32,
        w: u32,
        h: u32,
        d: u32,
        data: &[u8],
    ) {
        let data_dwords = data.len().div_ceil(4);
        let payload_len = (11 + data_dwords) as u16;
        self.dwords.reserve(12 + data_dwords);
        self.dwords.push(virgl_cmd0(
            VirglCmd::ResourceInlineWrite,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(res_handle);
        self.dwords.push(level);
        self.dwords.push(usage);
        self.dwords.push(stride);
        self.dwords.push(layer_stride);
        self.dwords.push(x);
        self.dwords.push(y);
        self.dwords.push(z);
        self.dwords.push(w);
        self.dwords.push(h);
        self.dwords.push(d);

        self.push_bytes_le_padded(data);
    }

    /// `VIRGL_CCMD_SET_SHADER_BUFFERS` (SSBO / Buffer UAV binding).
    pub fn set_shader_buffers(
        &mut self,
        shader_type: PipeShaderType,
        start_slot: u32,
        buffers: &[VirglShaderBuffer],
    ) {
        let payload_len = (2 + buffers.len() * 3) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetShaderBuffers,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(start_slot);
        for b in buffers {
            self.dwords.push(b.offset);
            self.dwords.push(b.length);
            self.dwords.push(b.res_handle);
        }
    }

    /// `VIRGL_CCMD_SET_SHADER_IMAGES` (RWTexture / Image UAV binding).
    pub fn set_shader_images(
        &mut self,
        shader_type: PipeShaderType,
        start_slot: u32,
        images: &[VirglShaderImage],
    ) {
        let payload_len = (2 + images.len() * 5) as u16;
        self.dwords.push(virgl_cmd0(
            VirglCmd::SetShaderImages,
            VirglObjectType::Null,
            payload_len,
        ));
        self.dwords.push(shader_type as u32);
        self.dwords.push(start_slot);
        for img in images {
            self.dwords.push(img.format as u32);
            self.dwords.push(img.access);
            self.dwords.push(img.layer_offset);
            self.dwords.push(img.level_size);
            self.dwords.push(img.res_handle);
        }
    }

    /// `VIRGL_CCMD_CLEAR_TEXTURE` (Clear texture/UAV region to raw 4x32-bit pattern).
    #[allow(clippy::too_many_arguments)]
    pub fn clear_texture(
        &mut self,
        res_handle: u32,
        level: u32,
        x: u32,
        y: u32,
        z: u32,
        w: u32,
        h: u32,
        d: u32,
        clear_words: [u32; 4],
    ) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::ClearTexture,
            VirglObjectType::Null,
            12,
        ));
        self.dwords.push(res_handle);
        self.dwords.push(level);
        self.dwords.push(x);
        self.dwords.push(y);
        self.dwords.push(z);
        self.dwords.push(w);
        self.dwords.push(h);
        self.dwords.push(d);
        self.dwords.push(clear_words[0]);
        self.dwords.push(clear_words[1]);
        self.dwords.push(clear_words[2]);
        self.dwords.push(clear_words[3]);
    }

    /// `VIRGL_CCMD_CLEAR_SURFACE` (Scissor-bounded sub-rectangle clear on a `VIRGL_OBJECT_SURFACE`).
    ///
    /// Unlike `VIRGL_CCMD_CLEAR` (where `virglrenderer`'s `vrend_clear` unconditionally disables
    /// `GL_SCISSOR_TEST`), `vrend_clear_surface` enables `GL_SCISSOR_TEST` for `(dst_x, dst_y, width, height)`
    /// on an auxiliary blit FBO without disturbing the currently bound framebuffer or rasterizer state.
    #[allow(clippy::too_many_arguments)]
    pub fn clear_surface(
        &mut self,
        surf_handle: u32,
        buffers: u32,
        color_words: [u32; 4],
        dst_x: u32,
        dst_y: u32,
        width: u32,
        height: u32,
        render_condition: bool,
    ) {
        let s0 = (u32::from(render_condition) & 0x1) | ((buffers & 0x7) << 1);
        self.dwords.push(virgl_cmd0(
            VirglCmd::ClearSurface,
            VirglObjectType::Null,
            10,
        ));
        self.dwords.push(s0);
        self.dwords.push(surf_handle);
        self.dwords.push(color_words[0]);
        self.dwords.push(color_words[1]);
        self.dwords.push(color_words[2]);
        self.dwords.push(color_words[3]);
        self.dwords.push(dst_x);
        self.dwords.push(dst_y);
        self.dwords.push(width);
        self.dwords.push(height);
    }

    /// `VIRGL_CCMD_LAUNCH_GRID` (Compute Shader Dispatch)
    pub fn launch_grid(&mut self, block: [u32; 3], grid: [u32; 3]) {
        self.dwords
            .push(virgl_cmd0(VirglCmd::LaunchGrid, VirglObjectType::Null, 8));
        self.dwords.push(block[0]);
        self.dwords.push(block[1]);
        self.dwords.push(block[2]);
        self.dwords.push(grid[0]);
        self.dwords.push(grid[1]);
        self.dwords.push(grid[2]);
        self.dwords.push(0); // indirect handle
        self.dwords.push(0); // indirect offset
    }

    /// `VIRGL_CCMD_MEMORY_BARRIER`
    pub fn memory_barrier(&mut self, flags: u32) {
        self.dwords.push(virgl_cmd0(
            VirglCmd::MemoryBarrier,
            VirglObjectType::Null,
            1,
        ));
        self.dwords.push(flags);
    }
}

/// Decoded VirGL command packet slice referencing a DWORD stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedVirglPacket<'a> {
    pub cmd_raw: u8,
    pub cmd: Option<VirglCmd>,
    pub obj_raw: u8,
    pub obj: Option<VirglObjectType>,
    pub payload: &'a [u32],
}

/// Error returned while decoding/validating a VirGL command stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirglDecodeError {
    TruncatedPayload {
        offset_dwords: usize,
        expected: usize,
        remaining: usize,
    },
    UnalignedByteLength(usize),
}

/// Streaming zero-copy VirGL command stream decoder & validator.
pub struct VirglDecoder<'a> {
    stream: &'a [u32],
    cursor: usize,
}

impl<'a> VirglDecoder<'a> {
    pub fn new(stream: &'a [u32]) -> Self {
        Self { stream, cursor: 0 }
    }

    pub fn next_packet(&mut self) -> Option<Result<DecodedVirglPacket<'a>, VirglDecodeError>> {
        if self.cursor >= self.stream.len() {
            return None;
        }
        let header = self.stream[self.cursor];
        let (cmd_raw, obj_raw, len) = virgl_unpack_cmd0(header);
        let payload_start = self.cursor + 1;
        let payload_len = len as usize;
        let remaining = self.stream.len().saturating_sub(payload_start);
        if remaining < payload_len {
            let offset_dwords = self.cursor;
            self.cursor = self.stream.len();
            return Some(Err(VirglDecodeError::TruncatedPayload {
                offset_dwords,
                expected: payload_len,
                remaining,
            }));
        }
        let payload = &self.stream[payload_start..payload_start + payload_len];
        self.cursor = payload_start + payload_len;
        Some(Ok(DecodedVirglPacket {
            cmd_raw,
            cmd: VirglCmd::from_u8(cmd_raw),
            obj_raw,
            obj: VirglObjectType::from_u8(obj_raw),
            payload,
        }))
    }
}
