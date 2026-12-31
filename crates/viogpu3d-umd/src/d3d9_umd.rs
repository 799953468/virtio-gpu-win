//! WDDM 1.2 (`0x3004`, Win8+) Direct3D 9 / 9Ex User-Mode Display Driver (`OpenAdapter`).
//!
//! Translates Direct3D 9 / 9Ex DDI calls (including WPF `wpfgfx` Tier 2 rendering,
//! SM 1.x/2.0/3.0 shaders, Fixed-Function Pipeline, user-memory streaming, and
//! D3D9Ex ↔ D3D11 shared surfaces) into VirGL 3D command streams submitted to `viogpu3d.sys`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use viogpu_abi::{adapter_cap_flags, ViogpuAllocationPrivateData, ViogpuEscapeAdapterCaps};
use virtio_gpu_proto::format::{
    PipeBlendFactor, PipeBlendFunc, PipeCompareFunc, PipeCullFace, PipeFormat, PipePolygonMode,
    PipePrimType, PipeShaderType, PipeStencilOp, PipeTexFilter, PipeTexMipFilter, PipeTexWrap,
    PipeTextureTarget,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuBox};
use virtio_gpu_proto::virgl::{
    VirglBlitInfo, VirglBlendState, VirglDsaState, VirglDrawVbo, VirglEncoder, VirglObjectType,
    VirglRasterizerState, VirglRtBlendState, VirglSamplerState, VirglScissor, VirglStencilFace,
    VirglVertexBuffer, VirglVertexElement, VirglViewport,
};
use wddm_sys::d3d9_umd::*;
use wddm_sys::nt::{BOOL, E_INVALIDARG, E_NOTIMPL, HANDLE, HRESULT, PVOID, S_OK, UINT};
use wddm_sys::umd::{
    D3DDDI_ADAPTERCALLBACKS, D3DDDI_ALLOCATIONINFO, D3DDDI_DEVICECALLBACKS,
    D3DDDI_MAX_BROADCAST_CONTEXT, D3DDDICB_ALLOCATE, D3DDDICB_CREATECONTEXT, D3DDDICB_DEALLOCATE,
    D3DDDICB_DESTROYCONTEXT, D3DDDICB_QUERYADAPTERINFO, D3DKMT_HANDLE,
};

use crate::dx9_to_tgsi::{
    synthesize_ffp_ps, synthesize_ffp_vs, translate_dx9_to_tgsi, Dx9InputMapping, FfpPsKey,
    FfpTexStageKey, FfpVsKey, TranslatedDx9Shader, D3DTA_CURRENT, D3DTA_TEXTURE, D3DTOP_DISABLE,
    D3DTOP_MODULATE, D3DTOP_SELECTARG1,
};
use crate::transport::{
    escape_attach_resource, escape_create_context, escape_create_resource_3d_ex,
    escape_destroy_context, escape_destroy_resource, escape_detach_resource, escape_submit_3d_dwords,
    escape_transfer_from_host_3d, escape_transfer_to_host_3d, escape_wait_fence, D3dkmtTransport,
    EscapeTransport, WddmCallbackTransport,
};

// VirGL bind & target flags
const VIRGL_BIND_DEPTH_STENCIL: u32 = 1 << 0;
const VIRGL_BIND_RENDER_TARGET: u32 = 1 << 1;
const VIRGL_BIND_SAMPLER_VIEW: u32 = 1 << 3;
const VIRGL_BIND_VERTEX_BUFFER: u32 = 1 << 4;
const VIRGL_BIND_INDEX_BUFFER: u32 = 1 << 5;
const VIRGL_BIND_SCANOUT: u32 = 1 << 18;
const PIPE_BUFFER: u32 = 0;
const PIPE_TEXTURE_2D: u32 = 2;
const PIPE_TEXTURE_3D: u32 = 3;
const PIPE_TEXTURE_CUBE: u32 = 4;
const PIPE_CLEAR_DEPTH: u32 = 1 << 0;
const PIPE_CLEAR_STENCIL: u32 = 1 << 1;
const PIPE_CLEAR_COLOR0: u32 = 1 << 2;

/// Maximum DWORDs sent in a single `Submit3d` chunk (48 KiB, matching D3D11 UMD).
const MAX_VIRGL_CHUNK_DWORDS: usize = 12 * 1024;

static NEXT_D3D9_CTX_SEQ: AtomicU32 = AtomicU32::new(1);

// ============================================================================
// Format Mapping (D3DDDIFORMAT -> Gallium PipeFormat + Bytes Per Pixel)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct D3d9FormatInfo {
    pipe_format: PipeFormat,
    /// Swizzle override `(r, g, b, a)` for sampler views (0=R,1=G,2=B,3=A,4=0,5=1).
    swizzle: [u8; 4],
    bytes_per_block: u32,
    block_dim: u32,
    is_depth: bool,
    has_stencil: bool,
}

fn d3d9_format_info(fmt: u32) -> D3d9FormatInfo {
    let rgba = [0, 1, 2, 3];
    match fmt {
        D3DDDIFMT_A8R8G8B8 => D3d9FormatInfo {
            pipe_format: PipeFormat::B8G8R8A8Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_X8R8G8B8 => D3d9FormatInfo {
            pipe_format: PipeFormat::B8G8R8X8Unorm,
            swizzle: [0, 1, 2, 5],
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A8B8G8R8 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8G8B8A8Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_X8B8G8R8 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8G8B8X8Unorm,
            swizzle: [0, 1, 2, 5],
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_R5G6B5 => D3d9FormatInfo {
            pipe_format: PipeFormat::B5G6R5Unorm,
            swizzle: [0, 1, 2, 5],
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A1R5G5B5 => D3d9FormatInfo {
            pipe_format: PipeFormat::B5G5R5A1Unorm,
            swizzle: rgba,
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_X1R5G5B5 => D3d9FormatInfo {
            pipe_format: PipeFormat::B5G5R5A1Unorm,
            swizzle: [0, 1, 2, 5],
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A4R4G4B4 => D3d9FormatInfo {
            pipe_format: PipeFormat::B4G4R4A4Unorm,
            swizzle: rgba,
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A8 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8Unorm,
            swizzle: [4, 4, 4, 0], // (0, 0, 0, R) -> exact A8 semantics on core GL!
            bytes_per_block: 1,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_L8 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8Unorm,
            swizzle: [0, 0, 0, 5], // (R, R, R, 1)
            bytes_per_block: 1,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A8L8 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8G8Unorm,
            swizzle: [0, 0, 0, 1], // (R, R, R, G)
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_L16 => D3d9FormatInfo {
            pipe_format: PipeFormat::R16Unorm,
            swizzle: [0, 0, 0, 5],
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A2B10G10R10 => D3d9FormatInfo {
            pipe_format: PipeFormat::R10G10B10A2Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A2R10G10B10 => D3d9FormatInfo {
            pipe_format: PipeFormat::R10G10B10A2Unorm,
            swizzle: [2, 1, 0, 3],
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_G16R16 => D3d9FormatInfo {
            pipe_format: PipeFormat::R16G16Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A16B16G16R16 => D3d9FormatInfo {
            pipe_format: PipeFormat::R16G16B16A16Unorm,
            swizzle: rgba,
            bytes_per_block: 8,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_R16F => D3d9FormatInfo {
            pipe_format: PipeFormat::R16Float,
            swizzle: rgba,
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_G16R16F => D3d9FormatInfo {
            pipe_format: PipeFormat::R16G16Float,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A16B16G16R16F => D3d9FormatInfo {
            pipe_format: PipeFormat::R16G16B16A16Float,
            swizzle: rgba,
            bytes_per_block: 8,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_R32F => D3d9FormatInfo {
            pipe_format: PipeFormat::R32Float,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_G32R32F => D3d9FormatInfo {
            pipe_format: PipeFormat::R32G32Float,
            swizzle: rgba,
            bytes_per_block: 8,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_A32B32G32R32F => D3d9FormatInfo {
            pipe_format: PipeFormat::R32G32B32A32Float,
            swizzle: rgba,
            bytes_per_block: 16,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_DXT1 => D3d9FormatInfo {
            pipe_format: PipeFormat::Dxt1Rgba,
            swizzle: rgba,
            bytes_per_block: 8,
            block_dim: 4,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_DXT2 | D3DDDIFMT_DXT3 => D3d9FormatInfo {
            pipe_format: PipeFormat::Dxt3Rgba,
            swizzle: rgba,
            bytes_per_block: 16,
            block_dim: 4,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_DXT4 | D3DDDIFMT_DXT5 => D3d9FormatInfo {
            pipe_format: PipeFormat::Dxt5Rgba,
            swizzle: rgba,
            bytes_per_block: 16,
            block_dim: 4,
            is_depth: false,
            has_stencil: false,
        },
        D3DDDIFMT_D24S8 | D3DDDIFMT_INTZ => D3d9FormatInfo {
            pipe_format: PipeFormat::Z24UnormS8Uint,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: true,
            has_stencil: true,
        },
        D3DDDIFMT_D24X8 => D3d9FormatInfo {
            pipe_format: PipeFormat::Z24X8Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: true,
            has_stencil: false,
        },
        D3DDDIFMT_D16 | D3DDDIFMT_D16_LOCKABLE => D3d9FormatInfo {
            pipe_format: PipeFormat::Z16Unorm,
            swizzle: rgba,
            bytes_per_block: 2,
            block_dim: 1,
            is_depth: true,
            has_stencil: false,
        },
        D3DDDIFMT_D32 => D3d9FormatInfo {
            pipe_format: PipeFormat::Z32Float,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: true,
            has_stencil: false,
        },
        D3DDDIFMT_VERTEXDATA | D3DDDIFMT_INDEX16 | D3DDDIFMT_INDEX32 => D3d9FormatInfo {
            pipe_format: PipeFormat::R8Unorm,
            swizzle: rgba,
            bytes_per_block: 1,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
        _ => D3d9FormatInfo {
            pipe_format: PipeFormat::B8G8R8A8Unorm,
            swizzle: rgba,
            bytes_per_block: 4,
            block_dim: 1,
            is_depth: false,
            has_stencil: false,
        },
    }
}

fn calc_surface_pitch(fmt: D3d9FormatInfo, width: u32) -> u32 {
    let blocks_x = (width.max(1) + fmt.block_dim - 1) / fmt.block_dim;
    blocks_x * fmt.bytes_per_block
}

fn calc_surface_bytes(fmt: D3d9FormatInfo, width: u32, height: u32, depth: u32) -> usize {
    let pitch = calc_surface_pitch(fmt, width) as usize;
    let blocks_y = ((height.max(1) + fmt.block_dim - 1) / fmt.block_dim) as usize;
    pitch * blocks_y * (depth.max(1) as usize)
}

fn d3dcolor_to_rgba(c: u32) -> [f32; 4] {
    let a = ((c >> 24) & 0xFF) as f32 / 255.0;
    let r = ((c >> 16) & 0xFF) as f32 / 255.0;
    let g = ((c >> 8) & 0xFF) as f32 / 255.0;
    let b = (c & 0xFF) as f32 / 255.0;
    [r, g, b, a]
}

fn d3d9_decl_type_to_pipe(decl_type: u8) -> PipeFormat {
    match decl_type {
        D3DDECLTYPE_FLOAT1 => PipeFormat::R32Float,
        D3DDECLTYPE_FLOAT2 => PipeFormat::R32G32Float,
        D3DDECLTYPE_FLOAT3 => PipeFormat::R32G32B32Float,
        D3DDECLTYPE_FLOAT4 => PipeFormat::R32G32B32A32Float,
        // D3DCOLOR is 0xAARRGGBB = [B, G, R, A] in little-endian memory!
        D3DDECLTYPE_D3DCOLOR => PipeFormat::B8G8R8A8Unorm,
        D3DDECLTYPE_UBYTE4 => PipeFormat::R8G8B8A8Uint,
        D3DDECLTYPE_SHORT2 => PipeFormat::R16G16Sint,
        D3DDECLTYPE_SHORT4 => PipeFormat::R16G16B16A16Sint,
        D3DDECLTYPE_UBYTE4N => PipeFormat::R8G8B8A8Unorm,
        D3DDECLTYPE_SHORT2N => PipeFormat::R16G16Snorm,
        D3DDECLTYPE_SHORT4N => PipeFormat::R16G16B16A16Snorm,
        D3DDECLTYPE_USHORT2N => PipeFormat::R16G16Unorm,
        D3DDECLTYPE_USHORT4N => PipeFormat::R16G16B16A16Unorm,
        D3DDECLTYPE_FLOAT16_2 => PipeFormat::R16G16Float,
        D3DDECLTYPE_FLOAT16_4 => PipeFormat::R16G16B16A16Float,
        _ => PipeFormat::R32G32B32A32Float,
    }
}

fn d3d9_blend_to_pipe(v: u32, is_alpha: bool) -> PipeBlendFactor {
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
        14 => {
            if is_alpha {
                PipeBlendFactor::ConstAlpha
            } else {
                PipeBlendFactor::ConstColor
            }
        }
        15 => {
            if is_alpha {
                PipeBlendFactor::InvConstAlpha
            } else {
                PipeBlendFactor::InvConstColor
            }
        }
        _ => PipeBlendFactor::One,
    }
}

fn d3d9_blend_op_to_pipe(v: u32) -> PipeBlendFunc {
    match v {
        1 => PipeBlendFunc::Add,
        2 => PipeBlendFunc::Subtract,
        3 => PipeBlendFunc::ReverseSubtract,
        4 => PipeBlendFunc::Min,
        5 => PipeBlendFunc::Max,
        _ => PipeBlendFunc::Add,
    }
}

fn d3d9_cmp_to_pipe(v: u32) -> PipeCompareFunc {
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

fn d3d9_stencil_op_to_pipe(v: u32) -> PipeStencilOp {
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

fn d3d9_tex_addr_to_pipe(v: u32) -> PipeTexWrap {
    match v {
        1 => PipeTexWrap::Repeat,
        2 => PipeTexWrap::MirrorRepeat,
        3 => PipeTexWrap::ClampToEdge,
        4 => PipeTexWrap::ClampToBorder,
        5 => PipeTexWrap::MirrorClampToEdge,
        _ => PipeTexWrap::Repeat,
    }
}

fn d3d9_prim_to_pipe(prim: u32, prim_count: u32) -> (PipePrimType, u32) {
    match prim {
        D3DPT_POINTLIST => (PipePrimType::Points, prim_count),
        D3DPT_LINELIST => (PipePrimType::Lines, prim_count.saturating_mul(2)),
        D3DPT_LINESTRIP => (PipePrimType::LineStrip, prim_count.saturating_add(1)),
        D3DPT_TRIANGLELIST => (PipePrimType::Triangles, prim_count.saturating_mul(3)),
        D3DPT_TRIANGLESTRIP => (PipePrimType::TriangleStrip, prim_count.saturating_add(2)),
        D3DPT_TRIANGLEFAN => (PipePrimType::TriangleFan, prim_count.saturating_add(2)),
        _ => (PipePrimType::Triangles, prim_count.saturating_mul(3)),
    }
}

fn mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = a[r * 4] * b[c]
                + a[r * 4 + 1] * b[4 + c]
                + a[r * 4 + 2] * b[8 + c]
                + a[r * 4 + 3] * b[12 + c];
        }
    }
    out
}

fn mat4_identity() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

// ============================================================================
// Supported D3D9 Format Table & Caps (WPF Tier 2 + D3D9.0c / SM 3.0)
// ============================================================================

// Note: Windows `d3d9.dll` strictly validates `FORMATOP` flags:
// 1. `FORMATOP_DISPLAYMODE | FORMATOP_3DACCELERATION` must only be set on valid D3D9 display
//    modes (`X8R8G8B8`, `R5G6B5`, etc.), NOT on `A8R8G8B8`.
// 2. `FORMATOP_CONVERT_TO_ARGB | FORMATOP_MEMBEROFGROUP_ARGB` must not be applied to non-ARGB
//    formats (e.g. `A8`, `R5G6B5`, float formats) or `d3d9.dll` rejects the entire caps block.
const COLOR_RT_OPS: u32 = FORMATOP_TEXTURE
    | FORMATOP_VOLUMETEXTURE
    | FORMATOP_CUBETEXTURE
    | FORMATOP_OFFSCREEN_RENDERTARGET
    | FORMATOP_SAME_FORMAT_RENDERTARGET
    | FORMATOP_SAME_FORMAT_UP_TO_ALPHA_RENDERTARGET
    | FORMATOP_OFFSCREENPLAIN
    | FORMATOP_SRGBREAD
    | FORMATOP_SRGBWRITE
    | FORMATOP_AUTOGENMIPMAP
    | FORMATOP_VERTEXTEXTURE;

const DISPLAY_RT_OPS: u32 = COLOR_RT_OPS | FORMATOP_DISPLAYMODE | FORMATOP_3DACCELERATION;

const TEX_ONLY_OPS: u32 = FORMATOP_TEXTURE
    | FORMATOP_VOLUMETEXTURE
    | FORMATOP_CUBETEXTURE
    | FORMATOP_OFFSCREENPLAIN
    | FORMATOP_SRGBREAD
    | FORMATOP_AUTOGENMIPMAP
    | FORMATOP_VERTEXTEXTURE;

const DEPTH_OPS: u32 =
    FORMATOP_ZSTENCIL | FORMATOP_ZSTENCIL_WITH_ARBITRARY_COLOR_DEPTH | FORMATOP_TEXTURE;

const D3D9_FORMAT_TABLE: &[FORMATOP] = &[
    FORMATOP { Format: D3DDDIFMT_A8R8G8B8, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_X8R8G8B8, Operations: DISPLAY_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A8B8G8R8, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_X8B8G8R8, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_R5G6B5, Operations: DISPLAY_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A1R5G5B5, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_X1R5G5B5, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A4R4G4B4, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A8, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_L8, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A8L8, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_L16, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A2B10G10R10, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A2R10G10B10, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_G16R16, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A16B16G16R16, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_R16F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_G16R16F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A16B16G16R16F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_R32F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_G32R32F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_A32B32G32R32F, Operations: COLOR_RT_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_DXT1, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_DXT2, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_DXT3, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_DXT4, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_DXT5, Operations: TEX_ONLY_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_D24S8, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_D24X8, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_D16, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_D16_LOCKABLE, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_D32, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
    FORMATOP { Format: D3DDDIFMT_INTZ, Operations: DEPTH_OPS, FlipMsTypes: 0, BltMsTypes: 0, PrivateFormatBitCount: 0 },
];

const D3D9_QUERY_TYPES: &[u32] = &[
    D3DDDIQUERYTYPE_VCACHE,
    D3DDDIQUERYTYPE_EVENT,
    D3DDDIQUERYTYPE_OCCLUSION,
    D3DDDIQUERYTYPE_TIMESTAMP,
    D3DDDIQUERYTYPE_TIMESTAMPDISJOINT,
    D3DDDIQUERYTYPE_TIMESTAMPFREQ,
];

fn build_d3dcaps9() -> D3DCAPS9 {
    D3DCAPS9 {
        DeviceType: D3DDEVTYPE_HAL,
        AdapterOrdinal: 0,
        Caps: 0x0002_0000, // D3DCAPS_READ_SCANLINE
        // D3DCAPS2_FULLSCREENGAMMA | CANCALIBRATEGAMMA | DYNAMICTEXTURES | CANAUTOGENMIPMAP | CANSHARERESOURCE
        Caps2: 0x0002_0000 | 0x0010_0000 | 0x2000_0000 | 0x4000_0000 | 0x8000_0000,
        // D3DCAPS3_ALPHA_FULLSCREEN_FLIP_OR_DISCARD | LINEAR_TO_SRGB_PRESENTATION | COPY_TO_VIDMEM | COPY_TO_SYSTEMMEM
        Caps3: 0x0000_0020 | 0x0000_0080 | 0x0000_0100 | 0x0000_0200,
        // D3DPRESENT_INTERVAL_ONE | TWO | THREE | FOUR | IMMEDIATE
        PresentationIntervals: 0x8000_000F,
        CursorCaps: 0x0000_0001, // D3DCURSORCAPS_COLOR
        // D3DDEVCAPS_EXECUTESYSTEMMEMORY | EXECUTEVIDEOMEMORY | TLVERTEXSYSTEMMEMORY | TLVERTEXVIDEOMEMORY |
        // TEXTUREVIDEOMEMORY | DRAWPRIMTLVERTEX | CANRENDERAFTERFLIP | TEXTURENONLOCALVIDMEM | DRAWPRIMITIVES2 |
        // DRAWPRIMITIVES2EX | HWTRANSFORMANDLIGHT | CANBLTSYSTONONLOCAL | HWRASTERIZATION | PUREDEVICE
        DevCaps: 0x0000_0010
            | 0x0000_0020
            | 0x0000_0040
            | 0x0000_0080
            | 0x0000_0200
            | 0x0000_0400
            | 0x0000_0800
            | 0x0000_1000
            | 0x0000_2000
            | 0x0000_8000
            | 0x0001_0000
            | 0x0002_0000
            | 0x0008_0000
            | 0x0010_0000,
        // MASKZ | CULLNONE | CULLCW | CULLCCW | COLORWRITEENABLE | CLIPPLANESCALEDPOINTS | CLIPTLVERTS |
        // TSSARGTEMP | BLENDOP | INDEPENDENTWRITEMASKS | SEPARATEALPHABLEND | MRTINDEPENDENTBITDEPTHS |
        // MRTPOSTPIXELSHADERBLENDING | FOGVERTEXCLAMPED
        PrimitiveMiscCaps: 0x0000_0002
            | 0x0000_0010
            | 0x0000_0020
            | 0x0000_0040
            | 0x0000_0080
            | 0x0000_0100
            | 0x0000_0200
            | 0x0000_0400
            | 0x0000_0800
            | 0x0000_4000
            | 0x0002_0000
            | 0x0004_0000
            | 0x0008_0000
            | 0x0010_0000,
        // DITHER | ZTEST | FOGVERTEX | FOGTABLE | MIPMAPLODBIAS | ANISOTROPY | COLORPERSPECTIVE |
        // SCISSORTEST | SLOPESCALEDEPTHBIAS | DEPTHBIAS
        RasterCaps: 0x0000_0001
            | 0x0000_0010
            | 0x0000_0080
            | 0x0000_0100
            | 0x0000_2000
            | 0x0002_0000
            | 0x0040_0000
            | 0x0100_0000
            | 0x0200_0000
            | 0x0400_0000,
        ZCmpCaps: 0x0000_00FF,
        SrcBlendCaps: 0x0000_3FFF,
        DestBlendCaps: 0x0000_3FFF,
        AlphaCmpCaps: 0x0000_00FF,
        // COLORGOURAUDRGB | SPECULARGOURAUDRGB | ALPHAGOURAUDBLEND | FOGGOURAUD
        ShadeCaps: 0x0000_0008 | 0x0000_0200 | 0x0000_4000 | 0x0008_0000,
        // PERSPECTIVE | ALPHA | TEXREPEATNOTSCALEDBYSIZE | CUBEMAP | VOLUMEMAP | MIPMAP |
        // MIPCUBEMAP | MIPVOLUMEMAP | PROJECTED
        TextureCaps: 0x0000_0001
            | 0x0000_0004
            | 0x0000_0040
            | 0x0000_0800
            | 0x0000_2000
            | 0x0000_4000
            | 0x0001_0000
            | 0x0000_8000
            | 0x0000_0400,
        // MINFPOINT | MINFLINEAR | MINFANISOTROPIC | MIPFPOINT | MIPFLINEAR | MAGFPOINT | MAGFLINEAR | MAGFANISOTROPIC
        TextureFilterCaps: 0x0000_0100
            | 0x0000_0200
            | 0x0000_0400
            | 0x0001_0000
            | 0x0002_0000
            | 0x0100_0000
            | 0x0200_0000
            | 0x0400_0000,
        CubeTextureFilterCaps: 0x0303_0300,
        VolumeTextureFilterCaps: 0x0303_0300,
        // WRAP | MIRROR | CLAMP | BORDER | INDEPENDENTUV | MIRRORONCE
        TextureAddressCaps: 0x0000_003F,
        VolumeTextureAddressCaps: 0x0000_003F,
        LineCaps: 0x0000_001F,
        MaxTextureWidth: 8192,
        MaxTextureHeight: 8192,
        MaxVolumeExtent: 2048,
        MaxTextureRepeat: 8192,
        MaxTextureAspectRatio: 8192,
        MaxAnisotropy: 16,
        MaxVertexW: 1.0e10,
        GuardBandLeft: -16384.0,
        GuardBandTop: -16384.0,
        GuardBandRight: 16384.0,
        GuardBandBottom: 16384.0,
        ExtentsAdjust: 0.0,
        StencilCaps: 0x0000_01FF,
        FVFCaps: 0x0010_0008, // 8 texcoord sets | PSIZE
        TextureOpCaps: 0x03FF_FFFF,
        MaxTextureBlendStages: 8,
        MaxSimultaneousTextures: 8,
        // TEXGEN | MATERIALSOURCE7 | DIRECTIONALLIGHTS | POSITIONALIGHTS | LOCALVIEWER | TWEENING
        VertexProcessingCaps: 0x0000_007B,
        MaxActiveLights: 8,
        MaxUserClipPlanes: 6,
        MaxVertexBlendMatrices: 4,
        MaxVertexBlendMatrixIndex: 0,
        MaxPointSize: 64.0,
        MaxPrimitiveCount: 0x00FF_FFFF,
        MaxVertexIndex: 0x00FF_FFFF,
        MaxStreams: 16,
        MaxStreamStride: 255,
        VertexShaderVersion: D3DVS_VERSION_3_0,
        MaxVertexShaderConst: 256,
        PixelShaderVersion: D3DPS_VERSION_3_0,
        PixelShader1xMaxValue: 65504.0,
        // STREAMOFFSET | CAN_STRETCHRECT_FROM_TEXTURES | VERTEXELEMENTSCANSHARESTREAMOFFSET
        DevCaps2: 0x0000_0001 | 0x0000_0010 | 0x0000_0040,
        MaxNpatchTessellationLevel: 0.0,
        Reserved5: 0,
        MasterAdapterOrdinal: 0,
        AdapterOrdinalInGroup: 0,
        NumberOfAdaptersInGroup: 1,
        DeclTypes: 0x0000_03FF,
        NumSimultaneousRTs: 4,
        StretchRectFilterCaps: 0x0300_0300,
        VS20Caps: D3DVSHADERCAPS2_0 {
            Caps: 1, // D3DVS20CAPS_PREDICATION
            DynamicFlowControlDepth: 24,
            NumTemps: 32,
            StaticFlowControlDepth: 4,
        },
        PS20Caps: D3DPSHADERCAPS2_0 {
            Caps: 0x1F, // ARBITRARYSWIZZLE | GRADIENTINSTRUCTIONS | PREDICATION | NODEPENDENTREADLIMIT | NOTEXINSTRUCTIONLIMIT
            DynamicFlowControlDepth: 24,
            NumTemps: 32,
            StaticFlowControlDepth: 4,
            NumInstructionSlots: 512,
        },
        VertexTextureFilterCaps: 0x0303_0300,
        MaxVShaderInstructionsExecuted: 65535,
        MaxPShaderInstructionsExecuted: 65535,
        MaxVertexShader30InstructionSlots: 4096,
        MaxPixelShader30InstructionSlots: 4096,
    }
}

// ============================================================================
// Adapter & Device State
// ============================================================================

struct D3d9Adapter {
    h_rt_adapter: HANDLE,
    _callbacks: *const D3DDDI_ADAPTERCALLBACKS,
    _interface: u32,
    _version: u32,
}

#[derive(Debug, Clone)]
struct D3d9Subresource {
    width: u32,
    height: u32,
    depth: u32,
    pitch: u32,
    slice_pitch: u32,
    offset: usize,
    size: usize,
    /// Runtime-owned system-memory pointer for `D3DDDIPOOL_SYSTEMMEM` resources (`pSurfList[i].pSysMem`).
    /// When non-null, `GetRenderTargetData` / `UpdateSurface` / `TexBlt` read/write this buffer directly
    /// because `d3d9.dll` hands this exact pointer to the application in `LockRect`.
    sys_mem_ptr: *mut u8,
    rtv_handle: u32,
}

/// WDDM 1.2 device callbacks copied by value from `D3DDDIARG_CREATEDEVICE::pCallbacks`.
/// Per WDK docs, `pCallbacks` may be stack-allocated by `d3d9.dll` and is only valid during `CreateDevice`.
#[derive(Clone, Copy, Default)]
struct D3d9Callbacks {
    pfn_allocate_cb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_ALLOCATE) -> HRESULT>,
    pfn_deallocate_cb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_DEALLOCATE) -> HRESULT>,
    pfn_present_cb: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pfn_destroy_context_cb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_DESTROYCONTEXT) -> HRESULT>,
}

struct D3d9Resource {
    h_rt_resource: HANDLE,
    km_alloc_handle: D3DKMT_HANDLE,
    host_res_id: u32,
    owns_host_res: bool,
    attached_to_ctx: bool,
    _format: u32,
    fmt_info: D3d9FormatInfo,
    _pool: u32,
    _flags: u32,
    _flags2: u32,
    target: u32,
    mip_levels: u32,
    subresources: Vec<D3d9Subresource>,
    sv_handle: u32,
    cpu_mem: Vec<u8>,
    lock_subres: Option<u32>,
    lock_readonly: bool,
}

struct D3d9VertexDecl {
    elements: Vec<D3DDDIVERTEXELEMENT>,
}

struct D3d9Shader {
    translated: TranslatedDx9Shader,
    virgl_handle: u32,
}

struct D3d9Query {
    query_type: u32,
    signaled: bool,
}

#[derive(Clone, Copy)]
struct D3d9StreamBinding {
    res_ptr: *mut D3d9Resource,
    um_ptr: *const c_void,
    offset: u32,
    stride: u32,
    freq: u32,
}

impl Default for D3d9StreamBinding {
    fn default() -> Self {
        Self {
            res_ptr: core::ptr::null_mut(),
            um_ptr: core::ptr::null(),
            offset: 0,
            stride: 0,
            freq: 1,
        }
    }
}

#[derive(Clone, Copy)]
struct D3d9TexStageState {
    color_op: u32,
    color_arg1: u32,
    color_arg2: u32,
    alpha_op: u32,
    alpha_arg1: u32,
    alpha_arg2: u32,
    texcoord_index: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    border_color: u32,
    mag_filter: u32,
    min_filter: u32,
    mip_filter: u32,
    mip_lod_bias: f32,
    max_mip_level: u32,
    max_anisotropy: u32,
}

impl D3d9TexStageState {
    fn new(stage: usize) -> Self {
        Self {
            color_op: if stage == 0 {
                D3DTOP_MODULATE
            } else {
                D3DTOP_DISABLE
            },
            color_arg1: D3DTA_TEXTURE,
            color_arg2: D3DTA_CURRENT,
            alpha_op: if stage == 0 {
                D3DTOP_SELECTARG1
            } else {
                D3DTOP_DISABLE
            },
            alpha_arg1: D3DTA_TEXTURE,
            alpha_arg2: D3DTA_CURRENT,
            texcoord_index: stage as u32,
            address_u: 1, // WRAP
            address_v: 1,
            address_w: 1,
            border_color: 0,
            mag_filter: 1, // POINT
            min_filter: 1,
            mip_filter: 0, // NONE
            mip_lod_bias: 0.0,
            max_mip_level: 0,
            max_anisotropy: 1,
        }
    }
}

#[derive(Clone)]
struct D3d9StateSnapshot {
    render_states: HashMap<u32, u32>,
    tex_stages: [D3d9TexStageState; 16],
    textures: [*mut D3d9Resource; 16],
    viewport: D3DDDIARG_VIEWPORTINFO,
    z_range: D3DDDIARG_ZRANGE,
    scissor: D3DDDI_RECT,
    world: [f32; 16],
    view: [f32; 16],
    proj: [f32; 16],
    vs: *mut D3d9Shader,
    ps: *mut D3d9Shader,
    vdecl: *mut D3d9VertexDecl,
    streams: [D3d9StreamBinding; 16],
    ib_res: *mut D3d9Resource,
    ib_stride: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BlendCacheKey {
    enable: bool,
    src_rgb: u8,
    dst_rgb: u8,
    op_rgb: u8,
    sep_alpha: bool,
    src_a: u8,
    dst_a: u8,
    op_a: u8,
    mask0: u8,
    mask1: u8,
    mask2: u8,
    mask3: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RasterCacheKey {
    cull: u8,
    fill: u8,
    flat: bool,
    scissor: bool,
    depth_bias_bits: u32,
    slope_bias_bits: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DsaCacheKey {
    z_enable: bool,
    z_write: bool,
    z_func: u8,
    alpha_enable: bool,
    alpha_func: u8,
    alpha_ref: u8,
    stencil_enable: bool,
    two_sided: bool,
    s_func: u8,
    s_fail: u8,
    s_zfail: u8,
    s_pass: u8,
    ccw_func: u8,
    ccw_fail: u8,
    ccw_zfail: u8,
    ccw_pass: u8,
    s_mask: u8,
    s_wmask: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerCacheKey {
    addr_u: u8,
    addr_v: u8,
    addr_w: u8,
    mag: u8,
    min: u8,
    mip: u8,
    aniso: u8,
    border: u32,
    lod_bias_bits: u32,
}

struct D3d9Device {
    _h_rt_adapter: HANDLE,
    h_rt_device: HANDLE,
    callbacks: D3d9Callbacks,
    wddm_ctx: HANDLE,
    transport: Box<dyn EscapeTransport>,
    ctx_id: u32,
    encoder: VirglEncoder,
    next_obj_handle: u32,
    last_fence: u64,

    // Active pipeline bindings
    render_targets: [(*mut D3d9Resource, u32); 4],
    depth_stencil: *mut D3d9Resource,
    fb_dirty: bool,
    viewport: D3DDDIARG_VIEWPORTINFO,
    z_range: D3DDDIARG_ZRANGE,
    vp_dirty: bool,
    scissor: D3DDDI_RECT,
    scissor_dirty: bool,

    render_states: HashMap<u32, u32>,
    blend_dirty: bool,
    raster_dirty: bool,
    dsa_dirty: bool,
    stencil_ref_dirty: bool,
    blend_factor_dirty: bool,

    tex_stages: [D3d9TexStageState; 16],
    textures: [*mut D3d9Resource; 16],
    samplers_dirty: bool,

    vs: *mut D3d9Shader,
    ps: *mut D3d9Shader,
    vdecl: *mut D3d9VertexDecl,
    streams: [D3d9StreamBinding; 16],
    ib_res: *mut D3d9Resource,
    ib_um_ptr: *const c_void,
    ib_stride: u32,

    // Shader constants
    vs_const_f: [[f32; 4]; 256],
    vs_const_i: [[i32; 4]; 16],
    vs_const_b: [u32; 16],
    vs_const_dirty: bool,
    ps_const_f: [[f32; 4]; 256],
    ps_const_i: [[i32; 4]; 16],
    ps_const_b: [u32; 16],
    ps_const_dirty: bool,

    // FFP transforms
    world: [f32; 16],
    view: [f32; 16],
    proj: [f32; 16],

    // Reusable host staging buffers for DrawPrimitiveUP / SetStreamSourceUm / SetIndicesUm
    up_vb_res_id: u32,
    up_vb_cap: usize,
    up_ib_res_id: u32,
    up_ib_cap: usize,

    // Cached VirGL state objects (cleaned up on DestroyDevice!)
    blend_cache: HashMap<BlendCacheKey, u32>,
    raster_cache: HashMap<RasterCacheKey, u32>,
    dsa_cache: HashMap<DsaCacheKey, u32>,
    sampler_cache: HashMap<SamplerCacheKey, u32>,
    ve_cache: HashMap<Vec<(u32, u32, u32, u32)>, u32>,
    ffp_vs_cache: HashMap<FfpVsKey, (u32, TranslatedDx9Shader)>,
    ffp_ps_cache: HashMap<FfpPsKey, (u32, TranslatedDx9Shader)>,

    bound_blend: u32,
    bound_raster: u32,
    bound_dsa: u32,
    bound_vs: u32,
    bound_ps: u32,
    bound_ve: u32,

    // StateBlock recording
    recording_stateblock: Option<u32>,
    stateblocks: HashMap<u32, D3d9StateSnapshot>,
    next_stateblock_id: u32,
}

impl D3d9Device {
    fn new(
        h_rt_adapter: HANDLE,
        h_rt_device: HANDLE,
        callbacks: *const D3DDDI_DEVICECALLBACKS,
    ) -> Result<(Self, Option<D3DDDICB_CREATECONTEXT>), HRESULT> {
        let mut transport: Box<dyn EscapeTransport> =
            Box::new(WddmCallbackTransport::new(h_rt_adapter, h_rt_device, callbacks));
        let seq = NEXT_D3D9_CTX_SEQ.fetch_add(1, Ordering::Relaxed);
        let ctx_name = format!("viogpu3d-d3d9-{seq}");
        let ctx_id =
            escape_create_context(transport.as_mut(), capset::VIRGL2, &ctx_name).map_err(|_| {
                D3DERR_NOTAVAILABLE
            })?;

        // Copy the WDDM 1.2 device callbacks we need by value (`pCallbacks` is only valid for the
        // duration of `CreateDevice` and is 224/112 bytes under `0x3004`).
        let mut cb_copy = D3d9Callbacks::default();
        let mut wddm_ctx: HANDLE = core::ptr::null_mut();
        let mut created_ctx: Option<D3DDDICB_CREATECONTEXT> = None;
        if !callbacks.is_null() {
            unsafe {
                cb_copy.pfn_allocate_cb = (*callbacks).pfnAllocateCb;
                cb_copy.pfn_deallocate_cb = (*callbacks).pfnDeallocateCb;
                cb_copy.pfn_present_cb = (*callbacks).pfnPresentCb;
                cb_copy.pfn_destroy_context_cb = (*callbacks).pfnDestroyContextCb;
                if let Some(create_ctx) = (*callbacks).pfnCreateContextCb {
                    let mut req: D3DDDICB_CREATECONTEXT = core::mem::zeroed();
                    req.NodeOrdinal = 0;
                    req.EngineAffinity = 1;
                    if create_ctx(h_rt_device, &mut req) == S_OK {
                        wddm_ctx = req.hContext;
                        created_ctx = Some(req);
                    }
                }
            }
        }

        let mut render_states = HashMap::with_capacity(64);
        render_states.insert(D3DDDIRS_ZENABLE, 0);
        render_states.insert(D3DDDIRS_ZWRITEENABLE, 1);
        render_states.insert(D3DDDIRS_ZFUNC, 4); // LESSEQUAL
        render_states.insert(D3DDDIRS_FILLMODE, 3); // SOLID
        render_states.insert(D3DDDIRS_SHADEMODE, 2); // GOURAUD
        render_states.insert(D3DDDIRS_CULLMODE, 3); // CCW (D3D9 default)
        render_states.insert(D3DDDIRS_ALPHABLENDENABLE, 0);
        render_states.insert(D3DDDIRS_SRCBLEND, 2); // ONE
        render_states.insert(D3DDDIRS_DESTBLEND, 1); // ZERO
        render_states.insert(D3DDDIRS_BLENDOP, 1); // ADD
        render_states.insert(D3DDDIRS_SEPARATEALPHABLENDENABLE, 0);
        render_states.insert(D3DDDIRS_SRCBLENDALPHA, 2);
        render_states.insert(D3DDDIRS_DESTBLENDALPHA, 1);
        render_states.insert(D3DDDIRS_BLENDOPALPHA, 1);
        render_states.insert(D3DDDIRS_ALPHATESTENABLE, 0);
        render_states.insert(D3DDDIRS_ALPHAFUNC, 8); // ALWAYS
        render_states.insert(D3DDDIRS_ALPHAREF, 0);
        render_states.insert(D3DDDIRS_COLORWRITEENABLE, 0x0F);
        render_states.insert(D3DDDIRS_COLORWRITEENABLE1, 0x0F);
        render_states.insert(D3DDDIRS_COLORWRITEENABLE2, 0x0F);
        render_states.insert(D3DDDIRS_COLORWRITEENABLE3, 0x0F);
        render_states.insert(D3DDDIRS_SCISSORTESTENABLE, 0);
        render_states.insert(D3DDDIRS_STENCILENABLE, 0);
        render_states.insert(D3DDDIRS_STENCILFAIL, 1);
        render_states.insert(D3DDDIRS_STENCILZFAIL, 1);
        render_states.insert(D3DDDIRS_STENCILPASS, 1);
        render_states.insert(D3DDDIRS_STENCILFUNC, 8);
        render_states.insert(D3DDDIRS_STENCILREF, 0);
        render_states.insert(D3DDDIRS_STENCILMASK, 0xFF);
        render_states.insert(D3DDDIRS_STENCILWRITEMASK, 0xFF);
        render_states.insert(D3DDDIRS_TWOSIDEDSTENCILMODE, 0);
        render_states.insert(D3DDDIRS_CCW_STENCILFAIL, 1);
        render_states.insert(D3DDDIRS_CCW_STENCILZFAIL, 1);
        render_states.insert(D3DDDIRS_CCW_STENCILPASS, 1);
        render_states.insert(D3DDDIRS_CCW_STENCILFUNC, 8);
        render_states.insert(D3DDDIRS_TEXTUREFACTOR, 0xFFFF_FFFF);
        render_states.insert(D3DDDIRS_BLENDFACTOR, 0xFFFF_FFFF);

        let tex_stages = core::array::from_fn(D3d9TexStageState::new);

        Ok((
            Self {
                _h_rt_adapter: h_rt_adapter,
                h_rt_device,
                callbacks: cb_copy,
                wddm_ctx,
                transport,
            ctx_id,
            encoder: VirglEncoder::new(),
            next_obj_handle: 1,
            last_fence: 0,
            render_targets: [(core::ptr::null_mut(), 0); 4],
            depth_stencil: core::ptr::null_mut(),
            fb_dirty: true,
            viewport: D3DDDIARG_VIEWPORTINFO {
                X: 0,
                Y: 0,
                Width: 1,
                Height: 1,
            },
            z_range: D3DDDIARG_ZRANGE {
                MinZ: 0.0,
                MaxZ: 1.0,
            },
            vp_dirty: true,
            scissor: D3DDDI_RECT::default(),
            scissor_dirty: false,
            render_states,
            blend_dirty: true,
            raster_dirty: true,
            dsa_dirty: true,
            stencil_ref_dirty: true,
            blend_factor_dirty: true,
            tex_stages,
            textures: [core::ptr::null_mut(); 16],
            samplers_dirty: true,
            vs: core::ptr::null_mut(),
            ps: core::ptr::null_mut(),
            vdecl: core::ptr::null_mut(),
            streams: [D3d9StreamBinding::default(); 16],
            ib_res: core::ptr::null_mut(),
            ib_um_ptr: core::ptr::null(),
            ib_stride: 2,
            vs_const_f: [[0.0; 4]; 256],
            vs_const_i: [[0; 4]; 16],
            vs_const_b: [0; 16],
            vs_const_dirty: true,
            ps_const_f: [[0.0; 4]; 256],
            ps_const_i: [[0; 4]; 16],
            ps_const_b: [0; 16],
            ps_const_dirty: true,
            world: mat4_identity(),
            view: mat4_identity(),
            proj: mat4_identity(),
            up_vb_res_id: 0,
            up_vb_cap: 0,
            up_ib_res_id: 0,
            up_ib_cap: 0,
            blend_cache: HashMap::new(),
            raster_cache: HashMap::new(),
            dsa_cache: HashMap::new(),
            sampler_cache: HashMap::new(),
            ve_cache: HashMap::new(),
            ffp_vs_cache: HashMap::new(),
            ffp_ps_cache: HashMap::new(),
            bound_blend: 0,
            bound_raster: 0,
            bound_dsa: 0,
            bound_vs: 0,
            bound_ps: 0,
            bound_ve: 0,
                recording_stateblock: None,
                stateblocks: HashMap::new(),
                next_stateblock_id: 1,
            },
            created_ctx,
        ))
    }

    #[inline]
    fn alloc_obj_handle(&mut self) -> u32 {
        let h = self.next_obj_handle;
        self.next_obj_handle = self.next_obj_handle.wrapping_add(1).max(1);
        h
    }

    #[inline]
    fn rs(&self, state: u32) -> u32 {
        self.render_states.get(&state).copied().unwrap_or(0)
    }

    fn flush_virgl(&mut self, wait: bool) {
        if !self.encoder.is_empty() {
            let dwords = self.encoder.as_dwords();
            let mut offset = 0usize;
            while offset < dwords.len() {
                let mut end = offset;
                while end < dwords.len() {
                    let pkt_len = ((dwords[end] >> 16) & 0xFFFF) as usize + 1;
                    let next_end = (end + pkt_len).min(dwords.len());
                    if end > offset && (next_end - offset) > MAX_VIRGL_CHUNK_DWORDS {
                        break;
                    }
                    end = next_end;
                }
                if end <= offset {
                    end = dwords.len();
                }
                if let Ok(fence) =
                    escape_submit_3d_dwords(self.transport.as_mut(), self.ctx_id, &dwords[offset..end])
                {
                    if fence > self.last_fence {
                        self.last_fence = fence;
                    }
                }
                offset = end;
            }
            self.encoder.clear_buffer();
        }
        if wait && self.last_fence != 0 {
            let _ = escape_wait_fence(self.transport.as_mut(), self.last_fence, 2000);
        }
    }

    fn maybe_flush_buffer(&mut self) {
        if self.encoder.as_dwords().len() >= (MAX_VIRGL_CHUNK_DWORDS * 3) / 4 {
            self.flush_virgl(false);
        }
    }

    fn ensure_rtv_surface(&mut self, res: &mut D3d9Resource, subres: usize) -> u32 {
        if res.host_res_id == 0 || subres >= res.subresources.len() {
            return 0;
        }
        if res.subresources[subres].rtv_handle != 0 {
            return res.subresources[subres].rtv_handle;
        }
        let h = self.alloc_obj_handle();
        let (level, layer) = if res.target == PIPE_TEXTURE_CUBE && res.mip_levels > 0 {
            (
                (subres as u32) % res.mip_levels,
                (subres as u32) / res.mip_levels,
            )
        } else {
            (subres as u32, 0)
        };
        self.encoder.create_surface(
            h,
            res.host_res_id,
            res.fmt_info.pipe_format,
            level,
            layer as u16,
            layer as u16,
        );
        res.subresources[subres].rtv_handle = h;
        h
    }

    fn ensure_sampler_view(&mut self, res: &mut D3d9Resource) -> u32 {
        if res.host_res_id == 0 {
            return 0;
        }
        if res.sv_handle != 0 {
            return res.sv_handle;
        }
        let h = self.alloc_obj_handle();
        let sw = res.fmt_info.swizzle;
        let last_level = res.mip_levels.saturating_sub(1).min(u8::MAX as u32) as u8;
        let last_layer: u16 = if res.target == PIPE_TEXTURE_CUBE { 5 } else { 0 };
        let pipe_target = match res.target {
            PIPE_TEXTURE_CUBE => PipeTextureTarget::TextureCube,
            PIPE_TEXTURE_3D => PipeTextureTarget::Texture3d,
            PIPE_BUFFER => PipeTextureTarget::Buffer,
            _ => PipeTextureTarget::Texture2d,
        };
        self.encoder.create_sampler_view_with_target(
            h,
            res.host_res_id,
            pipe_target,
            res.fmt_info.pipe_format,
            0,
            last_layer,
            0,
            last_level,
            sw,
        );
        res.sv_handle = h;
        h
    }

    fn ensure_up_buffer(&mut self, is_index: bool, data: &[u8]) -> u32 {
        if data.is_empty() {
            return 0;
        }
        let needed = data.len().max(256).next_power_of_two();
        let (res_id_slot, cap_slot, bind) = if is_index {
            (
                &mut self.up_ib_res_id,
                &mut self.up_ib_cap,
                VIRGL_BIND_INDEX_BUFFER,
            )
        } else {
            (
                &mut self.up_vb_res_id,
                &mut self.up_vb_cap,
                VIRGL_BIND_VERTEX_BUFFER,
            )
        };
        if *res_id_slot == 0 || *cap_slot < needed {
            let old = *res_id_slot;
            if old != 0 {
                self.flush_virgl(true);
                let _ = escape_detach_resource(self.transport.as_mut(), self.ctx_id, old);
                let _ = escape_destroy_resource(self.transport.as_mut(), self.ctx_id, old);
            }
            if let Ok(new_id) = escape_create_resource_3d_ex(
                self.transport.as_mut(),
                self.ctx_id,
                PIPE_BUFFER,
                PipeFormat::R8Unorm as u32,
                bind,
                needed as u32,
                1,
                1,
                1,
                0,
                0,
            ) {
                let _ = escape_attach_resource(self.transport.as_mut(), self.ctx_id, new_id);
                if is_index {
                    self.up_ib_res_id = new_id;
                    self.up_ib_cap = needed;
                } else {
                    self.up_vb_res_id = new_id;
                    self.up_vb_cap = needed;
                }
            }
        }
        let id = if is_index {
            self.up_ib_res_id
        } else {
            self.up_vb_res_id
        };
        if id != 0 {
            if data.len() <= 40 * 1024 {
                self.encoder.resource_inline_write(
                    id,
                    0,
                    0,
                    data.len() as u32,
                    0,
                    0,
                    0,
                    0,
                    data.len() as u32,
                    1,
                    1,
                    data,
                );
            } else {
                self.flush_virgl(false);
                let bx = VirtioGpuBox {
                    x: 0,
                    y: 0,
                    z: 0,
                    w: data.len() as u32,
                    h: 1,
                    d: 1,
                };
                let _ = escape_transfer_to_host_3d(
                    self.transport.as_mut(),
                    self.ctx_id,
                    id,
                    bx,
                    0,
                    0,
                    data.len() as u32,
                    0,
                    data,
                );
            }
        }
        id
    }

    fn sync_framebuffer(&mut self) {
        if !self.fb_dirty {
            return;
        }
        let mut cbufs = [0u32; 4];
        let mut count = 0usize;
        for i in 0..4 {
            let (ptr, sub) = self.render_targets[i];
            if !ptr.is_null() {
                let res = unsafe { &mut *ptr };
                let h = self.ensure_rtv_surface(res, sub as usize);
                cbufs[i] = h;
                if h != 0 {
                    count = i + 1;
                }
            }
        }
        let zsurf = if !self.depth_stencil.is_null() {
            let ds = unsafe { &mut *self.depth_stencil };
            self.ensure_rtv_surface(ds, 0)
        } else {
            0
        };
        self.encoder.set_framebuffer_state(zsurf, &cbufs[..count]);
        self.fb_dirty = false;
    }

    fn sync_viewport_and_scissor(&mut self) {
        if self.vp_dirty {
            let vp = VirglViewport::from_d3d11(
                self.viewport.X as f32,
                self.viewport.Y as f32,
                self.viewport.Width.max(1) as f32,
                self.viewport.Height.max(1) as f32,
                self.z_range.MinZ,
                self.z_range.MaxZ,
            );
            self.encoder.set_viewport_state(0, &[vp]);
            self.vp_dirty = false;
        }
        if self.scissor_dirty {
            let sc = VirglScissor {
                minx: self.scissor.left.max(0).min(u16::MAX as i32) as u16,
                miny: self.scissor.top.max(0).min(u16::MAX as i32) as u16,
                maxx: self.scissor.right.max(0).min(u16::MAX as i32) as u16,
                maxy: self.scissor.bottom.max(0).min(u16::MAX as i32) as u16,
            };
            self.encoder.set_scissor_state(0, &[sc]);
            self.scissor_dirty = false;
        }
    }

    fn sync_pipeline_states(&mut self) {
        if self.blend_dirty {
            let key = BlendCacheKey {
                enable: self.rs(D3DDDIRS_ALPHABLENDENABLE) != 0,
                src_rgb: self.rs(D3DDDIRS_SRCBLEND) as u8,
                dst_rgb: self.rs(D3DDDIRS_DESTBLEND) as u8,
                op_rgb: self.rs(D3DDDIRS_BLENDOP) as u8,
                sep_alpha: self.rs(D3DDDIRS_SEPARATEALPHABLENDENABLE) != 0,
                src_a: self.rs(D3DDDIRS_SRCBLENDALPHA) as u8,
                dst_a: self.rs(D3DDDIRS_DESTBLENDALPHA) as u8,
                op_a: self.rs(D3DDDIRS_BLENDOPALPHA) as u8,
                mask0: (self.rs(D3DDDIRS_COLORWRITEENABLE) & 0xF) as u8,
                mask1: (self.rs(D3DDDIRS_COLORWRITEENABLE1) & 0xF) as u8,
                mask2: (self.rs(D3DDDIRS_COLORWRITEENABLE2) & 0xF) as u8,
                mask3: (self.rs(D3DDDIRS_COLORWRITEENABLE3) & 0xF) as u8,
            };
            let handle = if let Some(&h) = self.blend_cache.get(&key) {
                h
            } else {
                let h = self.alloc_obj_handle();
                let masks = [key.mask0, key.mask1, key.mask2, key.mask3];
                let indep = masks.iter().any(|&m| m != key.mask0);
                let mut bs = VirglBlendState {
                    independent_blend_enable: indep,
                    ..VirglBlendState::default()
                };
                for i in 0..4 {
                    bs.rt[i] = VirglRtBlendState {
                        blend_enable: key.enable,
                        rgb_func: d3d9_blend_op_to_pipe(key.op_rgb as u32),
                        rgb_src_factor: d3d9_blend_to_pipe(key.src_rgb as u32, false),
                        rgb_dst_factor: d3d9_blend_to_pipe(key.dst_rgb as u32, false),
                        alpha_func: d3d9_blend_op_to_pipe(if key.sep_alpha {
                            key.op_a as u32
                        } else {
                            key.op_rgb as u32
                        }),
                        alpha_src_factor: d3d9_blend_to_pipe(
                            if key.sep_alpha {
                                key.src_a as u32
                            } else {
                                key.src_rgb as u32
                            },
                            true,
                        ),
                        alpha_dst_factor: d3d9_blend_to_pipe(
                            if key.sep_alpha {
                                key.dst_a as u32
                            } else {
                                key.dst_rgb as u32
                            },
                            true,
                        ),
                        colormask: masks[i],
                    };
                }
                self.encoder.create_blend(h, &bs);
                self.blend_cache.insert(key, h);
                h
            };
            if self.bound_blend != handle {
                self.encoder.bind_object(VirglObjectType::Blend, handle);
                self.bound_blend = handle;
            }
            self.blend_dirty = false;
        }

        if self.blend_factor_dirty {
            let rgba = d3dcolor_to_rgba(self.rs(D3DDDIRS_BLENDFACTOR));
            self.encoder.set_blend_color(rgba);
            self.blend_factor_dirty = false;
        }

        if self.raster_dirty {
            let key = RasterCacheKey {
                cull: self.rs(D3DDDIRS_CULLMODE) as u8,
                fill: self.rs(D3DDDIRS_FILLMODE) as u8,
                flat: self.rs(D3DDDIRS_SHADEMODE) == 1,
                scissor: self.rs(D3DDDIRS_SCISSORTESTENABLE) != 0,
                depth_bias_bits: self.rs(D3DDDIRS_DEPTHBIAS),
                slope_bias_bits: self.rs(D3DDDIRS_SLOPESCALEDEPTHBIAS),
            };
            let handle = if let Some(&h) = self.raster_cache.get(&key) {
                h
            } else {
                let h = self.alloc_obj_handle();
                let cull_face = match key.cull {
                    1 => PipeCullFace::None,
                    2 => PipeCullFace::Front, // D3DCULL_CW
                    _ => PipeCullFace::Back,  // D3DCULL_CCW
                };
                let fill = match key.fill {
                    1 => PipePolygonMode::Point,
                    2 => PipePolygonMode::Line,
                    _ => PipePolygonMode::Fill,
                };
                let rs = VirglRasterizerState {
                    flatshade: key.flat,
                    depth_clip: true,
                    clip_halfz: true,
                    rasterizer_discard: false,
                    cull_face,
                    fill_front: fill,
                    fill_back: fill,
                    scissor: key.scissor,
                    front_ccw: false,
                    multisample: false,
                    // Direct3D 9 uses integer pixel centers!
                    half_pixel_center: false,
                    clip_plane_enable: 0,
                    point_size: 1.0,
                    line_width: 1.0,
                    offset_units: f32::from_bits(key.depth_bias_bits),
                    offset_scale: f32::from_bits(key.slope_bias_bits),
                    offset_clamp: 0.0,
                };
                self.encoder.create_rasterizer(h, &rs);
                self.raster_cache.insert(key, h);
                h
            };
            if self.bound_raster != handle {
                self.encoder.bind_object(VirglObjectType::Rasterizer, handle);
                self.bound_raster = handle;
            }
            self.raster_dirty = false;
        }

        if self.dsa_dirty {
            let key = DsaCacheKey {
                z_enable: self.rs(D3DDDIRS_ZENABLE) != 0,
                z_write: self.rs(D3DDDIRS_ZWRITEENABLE) != 0,
                z_func: self.rs(D3DDDIRS_ZFUNC) as u8,
                alpha_enable: self.rs(D3DDDIRS_ALPHATESTENABLE) != 0,
                alpha_func: self.rs(D3DDDIRS_ALPHAFUNC) as u8,
                alpha_ref: (self.rs(D3DDDIRS_ALPHAREF) & 0xFF) as u8,
                stencil_enable: self.rs(D3DDDIRS_STENCILENABLE) != 0,
                two_sided: self.rs(D3DDDIRS_TWOSIDEDSTENCILMODE) != 0,
                s_func: self.rs(D3DDDIRS_STENCILFUNC) as u8,
                s_fail: self.rs(D3DDDIRS_STENCILFAIL) as u8,
                s_zfail: self.rs(D3DDDIRS_STENCILZFAIL) as u8,
                s_pass: self.rs(D3DDDIRS_STENCILPASS) as u8,
                ccw_func: self.rs(D3DDDIRS_CCW_STENCILFUNC) as u8,
                ccw_fail: self.rs(D3DDDIRS_CCW_STENCILFAIL) as u8,
                ccw_zfail: self.rs(D3DDDIRS_CCW_STENCILZFAIL) as u8,
                ccw_pass: self.rs(D3DDDIRS_CCW_STENCILPASS) as u8,
                s_mask: (self.rs(D3DDDIRS_STENCILMASK) & 0xFF) as u8,
                s_wmask: (self.rs(D3DDDIRS_STENCILWRITEMASK) & 0xFF) as u8,
            };
            let handle = if let Some(&h) = self.dsa_cache.get(&key) {
                h
            } else {
                let h = self.alloc_obj_handle();
                let front = VirglStencilFace {
                    enabled: key.stencil_enable,
                    func: d3d9_cmp_to_pipe(key.s_func as u32),
                    fail_op: d3d9_stencil_op_to_pipe(key.s_fail as u32),
                    zfail_op: d3d9_stencil_op_to_pipe(key.s_zfail as u32),
                    zpass_op: d3d9_stencil_op_to_pipe(key.s_pass as u32),
                    valuemask: key.s_mask,
                    writemask: key.s_wmask,
                };
                let back = if key.two_sided {
                    VirglStencilFace {
                        enabled: key.stencil_enable,
                        func: d3d9_cmp_to_pipe(key.ccw_func as u32),
                        fail_op: d3d9_stencil_op_to_pipe(key.ccw_fail as u32),
                        zfail_op: d3d9_stencil_op_to_pipe(key.ccw_zfail as u32),
                        zpass_op: d3d9_stencil_op_to_pipe(key.ccw_pass as u32),
                        valuemask: key.s_mask,
                        writemask: key.s_wmask,
                    }
                } else {
                    front
                };
                let dsa = VirglDsaState {
                    depth_enabled: key.z_enable,
                    depth_writemask: key.z_enable && key.z_write,
                    depth_func: d3d9_cmp_to_pipe(key.z_func as u32),
                    alpha_enabled: key.alpha_enable,
                    alpha_func: d3d9_cmp_to_pipe(key.alpha_func as u32),
                    alpha_ref: (key.alpha_ref as f32) / 255.0,
                    stencil_front: front,
                    stencil_back: back,
                };
                self.encoder.create_dsa(h, &dsa);
                self.dsa_cache.insert(key, h);
                h
            };
            if self.bound_dsa != handle {
                self.encoder.bind_object(VirglObjectType::Dsa, handle);
                self.bound_dsa = handle;
            }
            self.dsa_dirty = false;
        }

        if self.stencil_ref_dirty {
            let sref = (self.rs(D3DDDIRS_STENCILREF) & 0xFF) as u8;
            self.encoder.set_stencil_ref(sref, sref);
            self.stencil_ref_dirty = false;
        }
    }

    fn sync_samplers_and_textures(&mut self, used_mask: u32) {
        if used_mask == 0 {
            return;
        }
        let mut max_slot = 0usize;
        let mut svs = [0u32; 16];
        let mut samps = [0u32; 16];
        for i in 0..16 {
            if (used_mask & (1 << i)) == 0 {
                continue;
            }
            max_slot = i + 1;
            let tex_ptr = self.textures[i];
            if !tex_ptr.is_null() {
                let tex = unsafe { &mut *tex_ptr };
                svs[i] = self.ensure_sampler_view(tex);
            }
            let st = self.tex_stages[i];
            let key = SamplerCacheKey {
                addr_u: st.address_u as u8,
                addr_v: st.address_v as u8,
                addr_w: st.address_w as u8,
                mag: st.mag_filter as u8,
                min: st.min_filter as u8,
                mip: st.mip_filter as u8,
                aniso: st.max_anisotropy.min(16) as u8,
                border: st.border_color,
                lod_bias_bits: st.mip_lod_bias.to_bits(),
            };
            let samp_h = if let Some(&h) = self.sampler_cache.get(&key) {
                h
            } else {
                let h = self.alloc_obj_handle();
                let ss = VirglSamplerState {
                    wrap_s: d3d9_tex_addr_to_pipe(key.addr_u as u32),
                    wrap_t: d3d9_tex_addr_to_pipe(key.addr_v as u32),
                    wrap_r: d3d9_tex_addr_to_pipe(key.addr_w as u32),
                    min_img_filter: if key.min >= 2 {
                        PipeTexFilter::Linear
                    } else {
                        PipeTexFilter::Nearest
                    },
                    min_mip_filter: match key.mip {
                        1 => PipeTexMipFilter::Nearest,
                        2 | 3 => PipeTexMipFilter::Linear,
                        _ => PipeTexMipFilter::None,
                    },
                    mag_img_filter: if key.mag >= 2 {
                        PipeTexFilter::Linear
                    } else {
                        PipeTexFilter::Nearest
                    },
                    compare_mode: false,
                    compare_func: PipeCompareFunc::Never,
                    seamless_cube_map: true,
                    max_anisotropy: if key.min == 3 || key.mag == 3 {
                        key.aniso
                    } else {
                        0
                    },
                    lod_bias: st.mip_lod_bias,
                    min_lod: 0.0,
                    max_lod: if key.mip == 0 { 0.0 } else { 1000.0 },
                    border_color: d3dcolor_to_rgba(key.border),
                };
                self.encoder.create_sampler_state(h, &ss);
                self.sampler_cache.insert(key, h);
                h
            };
            samps[i] = samp_h;
        }
        if max_slot > 0 {
            self.encoder
                .set_sampler_views(PipeShaderType::Fragment, 0, &svs[..max_slot]);
            self.encoder
                .bind_sampler_states(PipeShaderType::Fragment, 0, &samps[..max_slot]);
        }
        self.samplers_dirty = false;
    }

    fn bind_shaders_and_constants(&mut self) -> (Vec<Dx9InputMapping>, u32) {
        // 1. Vertex Shader (programmable or FFP)
        let (vs_handle, vs_inputs, vs_is_ffp, vs_ffp_transformed, vs_max_c, vs_uses_i, vs_uses_b) =
            if !self.vs.is_null() {
                let sh = unsafe { &*self.vs };
                (
                    sh.virgl_handle,
                    sh.translated.inputs.clone(),
                    false,
                    false,
                    sh.translated.max_const_reg,
                    sh.translated.uses_int_consts,
                    sh.translated.uses_bool_consts,
                )
            } else {
                let mut is_transformed = false;
                let mut has_color0 = false;
                let mut has_color1 = false;
                let mut texcoord_mask = 0u8;
                if !self.vdecl.is_null() {
                    let decl = unsafe { &*self.vdecl };
                    for el in &decl.elements {
                        match el.Usage {
                            D3DDECLUSAGE_POSITIONT => is_transformed = true,
                            D3DDECLUSAGE_COLOR if el.UsageIndex == 0 => has_color0 = true,
                            D3DDECLUSAGE_COLOR if el.UsageIndex == 1 => has_color1 = true,
                            D3DDECLUSAGE_TEXCOORD if el.UsageIndex < 4 => {
                                texcoord_mask |= 1 << el.UsageIndex;
                            }
                            _ => {}
                        }
                    }
                }
                let key = FfpVsKey {
                    is_transformed,
                    has_color0,
                    has_color1,
                    texcoord_mask,
                };
                let (h, tr) = if let Some((h, tr)) = self.ffp_vs_cache.get(&key) {
                    (*h, tr.clone())
                } else {
                    let tr = synthesize_ffp_vs(key);
                    let h = self.alloc_obj_handle();
                    self.encoder
                        .create_shader(h, PipeShaderType::Vertex, &tr.tgsi, tr.num_tokens);
                    self.ffp_vs_cache.insert(key, (h, tr.clone()));
                    (h, tr)
                };
                (h, tr.inputs, true, is_transformed, tr.max_const_reg, false, false)
            };

        if self.bound_vs != vs_handle {
            self.encoder.bind_shader(vs_handle, PipeShaderType::Vertex);
            self.bound_vs = vs_handle;
        }

        // Upload VS constants
        if vs_is_ffp {
            if vs_ffp_transformed {
                let w = self.viewport.Width.max(1) as f32;
                let h = self.viewport.Height.max(1) as f32;
                let x = self.viewport.X as f32;
                let y = self.viewport.Y as f32;
                let c = [2.0 / w, -2.0 / h, -1.0 - 2.0 * x / w, 1.0 + 2.0 * y / h];
                let words = [
                    c[0].to_bits(),
                    c[1].to_bits(),
                    c[2].to_bits(),
                    c[3].to_bits(),
                ];
                self.encoder
                    .set_constant_buffer(PipeShaderType::Vertex, 0, &words);
            } else {
                let wv = mat4_mul(&self.world, &self.view);
                let wvp = mat4_mul(&wv, &self.proj);
                // Transpose to columns for DP4 in TGSI
                let mut words = [0u32; 16];
                for c in 0..4 {
                    for r in 0..4 {
                        words[c * 4 + r] = wvp[r * 4 + c].to_bits();
                    }
                }
                self.encoder
                    .set_constant_buffer(PipeShaderType::Vertex, 0, &words);
            }
        } else if vs_max_c > 0 && self.vs_const_dirty {
            let count = (vs_max_c as usize).min(288);
            let mut words = Vec::with_capacity(count * 4);
            let f_count = count.min(256);
            for i in 0..f_count {
                for comp in 0..4 {
                    words.push(self.vs_const_f[i][comp].to_bits());
                }
            }
            if vs_uses_i || vs_uses_b {
                while words.len() < 256 * 4 {
                    words.push(0);
                }
                for i in 0..16 {
                    for comp in 0..4 {
                        words.push((self.vs_const_i[i][comp] as f32).to_bits());
                    }
                }
                if vs_uses_b {
                    for i in 0..16 {
                        let fv = if self.vs_const_b[i] != 0 { 1.0f32 } else { 0.0f32 };
                        words.push(fv.to_bits());
                        words.push(0);
                        words.push(0);
                        words.push(0);
                    }
                }
            }
            self.encoder
                .set_constant_buffer(PipeShaderType::Vertex, 0, &words);
            self.vs_const_dirty = false;
        }

        // 2. Pixel Shader (programmable or FFP)
        let (ps_handle, used_samplers, ps_is_ffp, ps_max_c, ps_uses_i, ps_uses_b) =
            if !self.ps.is_null() {
                let sh = unsafe { &*self.ps };
                (
                    sh.virgl_handle,
                    sh.translated.used_samplers,
                    false,
                    sh.translated.max_const_reg,
                    sh.translated.uses_int_consts,
                    sh.translated.uses_bool_consts,
                )
            } else {
                let mut stages = [FfpTexStageKey::default(); 4];
                for i in 0..4 {
                    let st = self.tex_stages[i];
                    stages[i] = FfpTexStageKey {
                        color_op: st.color_op as u8,
                        color_arg1: st.color_arg1 as u8,
                        color_arg2: st.color_arg2 as u8,
                        alpha_op: st.alpha_op as u8,
                        alpha_arg1: st.alpha_arg1 as u8,
                        alpha_arg2: st.alpha_arg2 as u8,
                        has_texture: !self.textures[i].is_null(),
                        texcoord_index: (st.texcoord_index & 3) as u8,
                    };
                }
                let alpha_test_func = if self.rs(D3DDDIRS_ALPHATESTENABLE) != 0 {
                    (self.rs(D3DDDIRS_ALPHAFUNC) & 0xF) as u8
                } else {
                    0
                };
                let key = FfpPsKey {
                    stages,
                    alpha_test_func,
                };
                let (h, tr) = if let Some((h, tr)) = self.ffp_ps_cache.get(&key) {
                    (*h, tr.clone())
                } else {
                    let tr = synthesize_ffp_ps(key);
                    let h = self.alloc_obj_handle();
                    self.encoder
                        .create_shader(h, PipeShaderType::Fragment, &tr.tgsi, tr.num_tokens);
                    self.ffp_ps_cache.insert(key, (h, tr.clone()));
                    (h, tr)
                };
                (h, tr.used_samplers, true, tr.max_const_reg, false, false)
            };

        if self.bound_ps != ps_handle {
            self.encoder.bind_shader(ps_handle, PipeShaderType::Fragment);
            self.bound_ps = ps_handle;
        }

        if ps_is_ffp {
            let tf = d3dcolor_to_rgba(self.rs(D3DDDIRS_TEXTUREFACTOR));
            let aref = (self.rs(D3DDDIRS_ALPHAREF) & 0xFF) as f32 / 255.0;
            let words = [
                tf[0].to_bits(),
                tf[1].to_bits(),
                tf[2].to_bits(),
                tf[3].to_bits(),
                aref.to_bits(),
                0,
                0,
                0,
            ];
            self.encoder
                .set_constant_buffer(PipeShaderType::Fragment, 0, &words);
        } else if ps_max_c > 0 && self.ps_const_dirty {
            let count = (ps_max_c as usize).min(288);
            let mut words = Vec::with_capacity(count * 4);
            let f_count = count.min(256);
            for i in 0..f_count {
                for comp in 0..4 {
                    words.push(self.ps_const_f[i][comp].to_bits());
                }
            }
            if ps_uses_i || ps_uses_b {
                while words.len() < 256 * 4 {
                    words.push(0);
                }
                for i in 0..16 {
                    for comp in 0..4 {
                        words.push((self.ps_const_i[i][comp] as f32).to_bits());
                    }
                }
                if ps_uses_b {
                    for i in 0..16 {
                        let fv = if self.ps_const_b[i] != 0 { 1.0f32 } else { 0.0f32 };
                        words.push(fv.to_bits());
                        words.push(0);
                        words.push(0);
                        words.push(0);
                    }
                }
            }
            self.encoder
                .set_constant_buffer(PipeShaderType::Fragment, 0, &words);
            self.ps_const_dirty = false;
        }

        (vs_inputs, used_samplers)
    }

    fn sync_vertex_input(
        &mut self,
        vs_inputs: &[Dx9InputMapping],
        um_vertex_count: usize,
        stream0_extra_offset: u32,
    ) -> u32 {
        let mut elements: Vec<VirglVertexElement> = Vec::with_capacity(vs_inputs.len());
        let mut vbos: Vec<VirglVertexBuffer> = Vec::with_capacity(vs_inputs.len());
        let mut instance_count: u32 = 1;

        // Upload stream 0 user-memory or D3DPOOL_SYSTEMMEM ring VB (`d3d9.dll` backs
        // `DrawPrimitiveUP` and dynamic stream VBs with `D3DDDIPOOL_SYSTEMMEM` + `pSysMem`).
        let mut stream0_um_res: u32 = 0;
        let mut stream0_um_offset_applied = false;
        let st0 = self.streams[0];
        if st0.stride > 0 && um_vertex_count > 0 {
            let base_off = st0.offset.saturating_add(stream0_extra_offset) as usize;
            let needed = um_vertex_count.saturating_mul(st0.stride as usize);
            if !st0.um_ptr.is_null() {
                let slice = unsafe {
                    core::slice::from_raw_parts(
                        (st0.um_ptr as *const u8).add(base_off),
                        needed,
                    )
                };
                stream0_um_res = self.ensure_up_buffer(false, slice);
                stream0_um_offset_applied = true;
            } else if !st0.res_ptr.is_null() {
                let res0 = unsafe { &*st0.res_ptr };
                if res0.host_res_id == 0 {
                    if let Some(sr0) = res0.subresources.first() {
                        if base_off < sr0.size {
                            let avail = sr0.size - base_off;
                            let copy_len = needed.min(avail);
                            if copy_len > 0 {
                                let slice: &[u8] = if !sr0.sys_mem_ptr.is_null() {
                                    unsafe {
                                        core::slice::from_raw_parts(
                                            sr0.sys_mem_ptr.add(base_off),
                                            copy_len,
                                        )
                                    }
                                } else {
                                    let end = (sr0.offset + base_off + copy_len)
                                        .min(res0.cpu_mem.len());
                                    &res0.cpu_mem[sr0.offset + base_off..end]
                                };
                                stream0_um_res = self.ensure_up_buffer(false, slice);
                                stream0_um_offset_applied = true;
                            }
                        }
                    }
                }
            }
        }

        // Check D3D9 stream source frequency (instancing):
        // Stream 0 with bit 30 set (`D3DSTREAMSOURCE_INDEXEDDATA = 0x4000_0000`) gives instance count.
        // Stream N with bit 31 set (`D3DSTREAMSOURCE_INSTANCEDATA = 0x8000_0000`) gives divisor.
        if (self.streams[0].freq & 0x4000_0000) != 0 {
            instance_count = (self.streams[0].freq & 0x3FFF_FFFF).max(1);
        }

        let decl_elems: &[D3DDDIVERTEXELEMENT] = if !self.vdecl.is_null() {
            unsafe { &(*self.vdecl).elements }
        } else {
            &[]
        };

        // Remap each attribute to its own VBO slot `i` to avoid upstream virglrenderer's
        // `glVertexBindingDivisor(i, ve[i].instance_divisor)` bug (identical to D3D11 UMD fix!).
        for (attr_idx, inp) in vs_inputs.iter().enumerate() {
            let matched = decl_elems
                .iter()
                .find(|el| {
                    (el.Usage == inp.usage && el.UsageIndex == inp.usage_index)
                        || (inp.usage == D3DDECLUSAGE_POSITION
                            && el.Usage == D3DDECLUSAGE_POSITIONT
                            && inp.usage_index == 0)
                        || (inp.usage == D3DDECLUSAGE_POSITIONT
                            && el.Usage == D3DDECLUSAGE_POSITION
                            && inp.usage_index == 0)
                })
                .or_else(|| decl_elems.get(attr_idx));

            let (stream_idx, offset, pipe_fmt) = if let Some(el) = matched {
                (
                    (el.Stream as usize).min(15),
                    el.Offset as u32,
                    d3d9_decl_type_to_pipe(el.Type),
                )
            } else {
                (0, 0, PipeFormat::R32G32B32A32Float)
            };

            let st = self.streams[stream_idx];
            let divisor = if stream_idx > 0 && (st.freq & 0x8000_0000) != 0 {
                (st.freq & 0x3FFF_FFFF).max(1)
            } else {
                0
            };

            let res_handle = if stream_idx == 0 && stream0_um_res != 0 {
                stream0_um_res
            } else if !st.res_ptr.is_null() {
                unsafe { (*st.res_ptr).host_res_id }
            } else {
                0
            };
            let base_off = if stream_idx == 0 {
                if stream0_um_offset_applied {
                    0
                } else {
                    st.offset.saturating_add(stream0_extra_offset)
                }
            } else {
                st.offset
            };

            elements.push(VirglVertexElement {
                src_offset: offset,
                instance_divisor: divisor,
                vertex_buffer_index: attr_idx as u32,
                src_format: pipe_fmt,
            });
            vbos.push(VirglVertexBuffer {
                stride: st.stride,
                offset: base_off,
                res_handle,
            });
        }

        if !elements.is_empty() {
            let key: Vec<(u32, u32, u32, u32)> = elements
                .iter()
                .map(|e| {
                    (
                        e.src_offset,
                        e.instance_divisor,
                        e.vertex_buffer_index,
                        e.src_format as u32,
                    )
                })
                .collect();
            let ve_handle = if let Some(&h) = self.ve_cache.get(&key) {
                h
            } else {
                let h = self.alloc_obj_handle();
                self.encoder.create_vertex_elements(h, &elements);
                self.ve_cache.insert(key, h);
                h
            };
            if self.bound_ve != ve_handle {
                self.encoder
                    .bind_object(VirglObjectType::VertexElements, ve_handle);
                self.bound_ve = ve_handle;
            }
            self.encoder.set_vertex_buffers(&vbos);
        }

        instance_count
    }

    fn execute_draw(
        &mut self,
        prim_type: u32,
        prim_count: u32,
        indexed: bool,
        start: u32,
        index_bias: i32,
        min_index: u32,
        num_vertices: u32,
        stream0_byte_offset: u32,
        um_indices: Option<(*const c_void, u32)>,
    ) {
        if prim_count == 0 {
            return;
        }
        let (mode, count) = d3d9_prim_to_pipe(prim_type, prim_count);
        if count == 0 {
            return;
        }

        self.sync_framebuffer();
        self.sync_viewport_and_scissor();
        self.sync_pipeline_states();
        let (vs_inputs, used_samplers) = self.bind_shaders_and_constants();
        self.sync_samplers_and_textures(used_samplers);

        let um_vtx_count = if indexed {
            (min_index.saturating_add(num_vertices).max(count)) as usize
        } else {
            (start.saturating_add(count)) as usize
        };
        let instance_count = self.sync_vertex_input(&vs_inputs, um_vtx_count, stream0_byte_offset);

        let draw_start = if indexed {
            if let Some((idx_ptr, idx_stride)) = um_indices {
                let stride = idx_stride.max(2);
                let byte_len = (count as usize) * (stride as usize);
                if !idx_ptr.is_null() && byte_len > 0 {
                    let slice = unsafe { core::slice::from_raw_parts(idx_ptr as *const u8, byte_len) };
                    let ib_id = self.ensure_up_buffer(true, slice);
                    self.encoder.set_index_buffer(ib_id, stride, 0);
                }
                0
            } else if !self.ib_um_ptr.is_null() {
                let stride = self.ib_stride.max(2);
                let byte_len = ((start + count) as usize) * (stride as usize);
                let slice =
                    unsafe { core::slice::from_raw_parts(self.ib_um_ptr as *const u8, byte_len) };
                let ib_id = self.ensure_up_buffer(true, slice);
                self.encoder.set_index_buffer(ib_id, stride, start * stride);
                0
            } else if !self.ib_res.is_null() {
                let ib = unsafe { &*self.ib_res };
                let stride = self.ib_stride.max(2);
                if ib.host_res_id != 0 {
                    self.encoder
                        .set_index_buffer(ib.host_res_id, stride, start * stride);
                } else if let Some(sr) = ib.subresources.first() {
                    let byte_off = (start as usize).saturating_mul(stride as usize);
                    let byte_len = (count as usize).saturating_mul(stride as usize);
                    if byte_off < sr.size {
                        let copy_len = byte_len.min(sr.size - byte_off);
                        if copy_len > 0 {
                            let slice: &[u8] = if !sr.sys_mem_ptr.is_null() {
                                unsafe {
                                    core::slice::from_raw_parts(
                                        sr.sys_mem_ptr.add(byte_off),
                                        copy_len,
                                    )
                                }
                            } else {
                                let end = (sr.offset + byte_off + copy_len).min(ib.cpu_mem.len());
                                &ib.cpu_mem[sr.offset + byte_off..end]
                            };
                            let ib_id = self.ensure_up_buffer(true, slice);
                            self.encoder.set_index_buffer(ib_id, stride, 0);
                        }
                    }
                }
                0
            } else {
                return;
            }
        } else {
            start
        };

        let info = VirglDrawVbo {
            start: draw_start,
            count,
            mode,
            indexed,
            instance_count,
            index_bias,
            start_instance: 0,
            primitive_restart: false,
            restart_index: 0,
            min_index,
            max_index: if num_vertices > 0 {
                min_index.saturating_add(num_vertices - 1)
            } else {
                u32::MAX
            },
            count_from_so: 0,
            vertices_per_patch: 0,
        };
        self.encoder.draw_vbo(&info);
        self.maybe_flush_buffer();
    }

    fn destroy_all_cached_objects(&mut self) {
        for &h in self.blend_cache.values() {
            self.encoder.destroy_object(VirglObjectType::Blend, h);
        }
        self.blend_cache.clear();
        for &h in self.raster_cache.values() {
            self.encoder.destroy_object(VirglObjectType::Rasterizer, h);
        }
        self.raster_cache.clear();
        for &h in self.dsa_cache.values() {
            self.encoder.destroy_object(VirglObjectType::Dsa, h);
        }
        self.dsa_cache.clear();
        for &h in self.sampler_cache.values() {
            self.encoder.destroy_object(VirglObjectType::SamplerState, h);
        }
        self.sampler_cache.clear();
        for &h in self.ve_cache.values() {
            self.encoder
                .destroy_object(VirglObjectType::VertexElements, h);
        }
        self.ve_cache.clear();
        for &(h, _) in self.ffp_vs_cache.values() {
            self.encoder.destroy_object(VirglObjectType::Shader, h);
        }
        self.ffp_vs_cache.clear();
        for &(h, _) in self.ffp_ps_cache.values() {
            self.encoder.destroy_object(VirglObjectType::Shader, h);
        }
        self.ffp_ps_cache.clear();

        self.flush_virgl(true);

        if self.up_vb_res_id != 0 {
            let _ = escape_detach_resource(self.transport.as_mut(), self.ctx_id, self.up_vb_res_id);
            let _ = escape_destroy_resource(self.transport.as_mut(), self.ctx_id, self.up_vb_res_id);
            self.up_vb_res_id = 0;
        }
        if self.up_ib_res_id != 0 {
            let _ = escape_detach_resource(self.transport.as_mut(), self.ctx_id, self.up_ib_res_id);
            let _ = escape_destroy_resource(self.transport.as_mut(), self.ctx_id, self.up_ib_res_id);
            self.up_ib_res_id = 0;
        }
        let _ = escape_destroy_context(self.transport.as_mut(), self.ctx_id);

        if !self.wddm_ctx.is_null() {
            unsafe {
                if let Some(destroy_ctx) = self.callbacks.pfn_destroy_context_cb {
                    let req = D3DDDICB_DESTROYCONTEXT {
                        hContext: self.wddm_ctx,
                    };
                    let _ = destroy_ctx(self.h_rt_device, &req);
                }
            }
            self.wddm_ctx = core::ptr::null_mut();
        }
    }
}

// ============================================================================
// Adapter Entry Points (`OpenAdapter`, `GetCaps`, `CreateDevice`, `CloseAdapter`)
// ============================================================================

pub unsafe fn open_adapter_d3d9(args: *mut D3DDDIARG_OPENADAPTER) -> HRESULT {
    if args.is_null() || (*args).pAdapterFuncs.is_null() {
        return E_INVALIDARG;
    }

    // Verify VirtIO-GPU 3D hardware via KMD UMDRIVERPRIVATE query (AppContainer/DWM safe)
    // or fallback to D3DKMT when adapter callbacks are absent.
    let mut virgl_ok = false;
    if !(*args).pAdapterCallbacks.is_null() {
        if let Some(qai) = (*(*args).pAdapterCallbacks).pfnQueryAdapterInfoCb {
            let mut caps: ViogpuEscapeAdapterCaps = core::mem::zeroed();
            let mut q = D3DDDICB_QUERYADAPTERINFO {
                pPrivateDriverData: (&mut caps as *mut ViogpuEscapeAdapterCaps) as PVOID,
                PrivateDriverDataSize: size_of::<ViogpuEscapeAdapterCaps>() as u32,
            };
            if qai((*args).hAdapter, &mut q) == S_OK {
                virgl_ok = (caps.cap_flags & adapter_cap_flags::VIRGL_3D) != 0;
            }
        }
    } else if let Some((_, caps)) = D3dkmtTransport::open_first_viogpu() {
        if (caps.cap_flags & adapter_cap_flags::VIRGL_3D) != 0 {
            virgl_ok = true;
        }
    }
    if !virgl_ok {
        return D3DERR_NOTAVAILABLE;
    }

    let adapter = Box::new(D3d9Adapter {
        h_rt_adapter: (*args).hAdapter,
        _callbacks: (*args).pAdapterCallbacks,
        _interface: (*args).Interface,
        _version: (*args).Version,
    });

    (*args).hAdapter = Box::into_raw(adapter) as HANDLE;
    (*args).DriverVersion = D3D_UMD_INTERFACE_VERSION_WIN8;
    *(*args).pAdapterFuncs = D3DDDI_ADAPTERFUNCS {
        pfnGetCaps: Some(d3d9_get_caps),
        pfnCreateDevice: Some(d3d9_create_device),
        pfnCloseAdapter: Some(d3d9_close_adapter),
    };
    S_OK
}

unsafe extern "system" fn d3d9_close_adapter(h_adapter: HANDLE) -> HRESULT {
    if !h_adapter.is_null() {
        drop(Box::from_raw(h_adapter as *mut D3d9Adapter));
    }
    S_OK
}

unsafe extern "system" fn d3d9_get_caps(
    _h_adapter: HANDLE,
    p_data: *const D3DDDIARG_GETCAPS,
) -> HRESULT {
    if p_data.is_null() {
        return E_INVALIDARG;
    }
    let req = &*p_data;
    if req.pData.is_null() {
        return E_INVALIDARG;
    }

    match req.Type {
        D3DDDICAPS_GETD3D9CAPS => {
            if (req.DataSize as usize) < size_of::<D3DCAPS9>() {
                return E_INVALIDARG;
            }
            *(req.pData as *mut D3DCAPS9) = build_d3dcaps9();
            S_OK
        }
        D3DDDICAPS_GETFORMATCOUNT => {
            if (req.DataSize as usize) < size_of::<UINT>() {
                return E_INVALIDARG;
            }
            *(req.pData as *mut UINT) = D3D9_FORMAT_TABLE.len() as UINT;
            S_OK
        }
        D3DDDICAPS_GETFORMATDATA => {
            let need = D3D9_FORMAT_TABLE.len() * size_of::<FORMATOP>();
            if (req.DataSize as usize) < need {
                return E_INVALIDARG;
            }
            core::ptr::copy_nonoverlapping(
                D3D9_FORMAT_TABLE.as_ptr(),
                req.pData as *mut FORMATOP,
                D3D9_FORMAT_TABLE.len(),
            );
            S_OK
        }
        D3DDDICAPS_GETMULTISAMPLEQUALITYLEVELS => {
            if (req.DataSize as usize) < size_of::<DDIMULTISAMPLEQUALITYLEVELSDATA>() {
                return E_INVALIDARG;
            }
            let out = &mut *(req.pData as *mut DDIMULTISAMPLEQUALITYLEVELSDATA);
            out.QualityLevels = if out.MsType <= 1 { 1 } else { 0 };
            S_OK
        }
        D3DDDICAPS_GETD3DQUERYCOUNT => {
            if (req.DataSize as usize) < size_of::<UINT>() {
                return E_INVALIDARG;
            }
            *(req.pData as *mut UINT) = D3D9_QUERY_TYPES.len() as UINT;
            S_OK
        }
        D3DDDICAPS_GETD3DQUERYDATA => {
            let need = D3D9_QUERY_TYPES.len() * size_of::<UINT>();
            if (req.DataSize as usize) < need {
                return E_INVALIDARG;
            }
            core::ptr::copy_nonoverlapping(
                D3D9_QUERY_TYPES.as_ptr(),
                req.pData as *mut UINT,
                D3D9_QUERY_TYPES.len(),
            );
            S_OK
        }
        D3DDDICAPS_DDRAW => {
            if (req.DataSize as usize) < size_of::<DDRAW_CAPS>() {
                return E_INVALIDARG;
            }
            *(req.pData as *mut DDRAW_CAPS) = DDRAW_CAPS {
                Caps: 0x0000_0004, // DDRAW_CAPS_BLTDEPTHFILL
                Caps2: 0x0000_0004 | 0x0000_0008 | 0x0000_0010, // FLIPINTERVAL | FLIPNOVSYNC | DYNAMICTEXTURES
                CKeyCaps: 0,
                FxCaps: 0x0000_0003,
                MaxVideoPorts: 0,
            };
            S_OK
        }
        D3DDDICAPS_DDRAW_MODE_SPECIFIC => {
            if (req.DataSize as usize) < size_of::<DDRAW_MODE_SPECIFIC_CAPS>() {
                return E_INVALIDARG;
            }
            *(req.pData as *mut DDRAW_MODE_SPECIFIC_CAPS) = DDRAW_MODE_SPECIFIC_CAPS {
                Head: 0,
                Caps: 0x0000_0020, // MODE_CAPS_READSCANLINE
                CKeyCaps: 0,
                FxCaps: 0,
                MaxVisibleOverlays: 0,
                MinOverlayStretch: 1000,
                MaxOverlayStretch: 1000,
            };
            S_OK
        }
        D3DDDICAPS_GETDECODEGUIDCOUNT
        | D3DDDICAPS_GETVIDEOPROCESSORDEVICEGUIDCOUNT
        | D3DDDICAPS_GETEXTENSIONGUIDCOUNT
        | D3DDDICAPS_GETGAMMARAMPCAPS
        | D3DDDICAPS_GET_ARCHITECTURE_INFO => {
            if (req.DataSize as usize) >= size_of::<UINT>() {
                *(req.pData as *mut UINT) = 0;
            }
            S_OK
        }
        D3DDDICAPS_GET_SHADER_MIN_PRECISION_SUPPORT => {
            if (req.DataSize as usize) >= 8 {
                *(req.pData as *mut u64) = 0;
            } else if (req.DataSize as usize) >= 4 {
                *(req.pData as *mut u32) = 0;
            }
            S_OK
        }
        D3DDDICAPS_GET_SIMPLE_INSTANCING_SUPPORT => {
            if (req.DataSize as usize) >= size_of::<BOOL>() {
                *(req.pData as *mut BOOL) = 1;
            }
            S_OK
        }
        _ => E_NOTIMPL,
    }
}

unsafe extern "system" fn d3d9_create_device(
    h_adapter: HANDLE,
    args: *mut D3DDDIARG_CREATEDEVICE,
) -> HRESULT {
    if h_adapter.is_null() || args.is_null() || (*args).pDeviceFuncs.is_null() {
        return E_INVALIDARG;
    }
    let adapter = &*(h_adapter as *const D3d9Adapter);
    let (dev, created_ctx) =
        match D3d9Device::new(adapter.h_rt_adapter, (*args).hDevice, (*args).pCallbacks) {
            Ok(pair) => (Box::new(pair.0), pair.1),
            Err(hr) => return hr,
        };

    (*args).hDevice = Box::into_raw(dev) as HANDLE;
    if let Some(ctx) = created_ctx {
        (*args).pCommandBuffer = ctx.pCommandBuffer;
        (*args).CommandBufferSize = ctx.CommandBufferSize;
        (*args).pAllocationList = ctx.pAllocationList;
        (*args).AllocationListSize = ctx.AllocationListSize;
        (*args).pPatchLocationList = ctx.pPatchLocationList;
        (*args).PatchLocationListSize = ctx.PatchLocationListSize;
    }

    let f = &mut *(*args).pDeviceFuncs;
    *f = core::mem::zeroed();
    f.pfnSetRenderState = Some(d3d9_set_render_state);
    f.pfnUpdateWInfo = Some(d3d9_noop_2);
    f.pfnValidateDevice = Some(d3d9_validate_device);
    f.pfnSetTextureStageState = Some(d3d9_set_texture_stage_state);
    f.pfnSetTexture = Some(d3d9_set_texture);
    f.pfnSetPixelShader = Some(d3d9_set_pixel_shader);
    f.pfnSetPixelShaderConst = Some(d3d9_set_pixel_shader_const);
    f.pfnSetStreamSourceUm = Some(d3d9_set_stream_source_um);
    f.pfnSetIndices = Some(d3d9_set_indices);
    f.pfnSetIndicesUm = Some(d3d9_set_indices_um);
    f.pfnDrawPrimitive = Some(d3d9_draw_primitive);
    f.pfnDrawIndexedPrimitive = Some(d3d9_draw_indexed_primitive);
    f.pfnDrawRectPatch = Some(d3d9_noop_4_f32);
    f.pfnDrawTriPatch = Some(d3d9_noop_4_f32);
    f.pfnDrawPrimitive2 = Some(d3d9_draw_primitive2);
    f.pfnDrawIndexedPrimitive2 = Some(d3d9_draw_indexed_primitive2);
    f.pfnVolBlt = Some(d3d9_vol_blt);
    f.pfnBufBlt = Some(d3d9_buf_blt);
    f.pfnTexBlt = Some(d3d9_tex_blt);
    f.pfnStateSet = Some(d3d9_state_set);
    f.pfnSetPriority = Some(d3d9_set_priority);
    f.pfnClear = Some(d3d9_clear);
    f.pfnUpdatePalette = Some(d3d9_noop_3);
    f.pfnSetPalette = Some(d3d9_noop_2);
    f.pfnSetVertexShaderConst = Some(d3d9_set_vertex_shader_const);
    f.pfnMultiplyTransform = Some(d3d9_multiply_transform);
    f.pfnSetTransform = Some(d3d9_set_transform);
    f.pfnSetViewport = Some(d3d9_set_viewport);
    f.pfnSetZRange = Some(d3d9_set_zrange);
    f.pfnSetMaterial = Some(d3d9_noop_2);
    f.pfnSetLight = Some(d3d9_noop_3);
    f.pfnCreateLight = Some(d3d9_noop_2);
    f.pfnDestroyLight = Some(d3d9_noop_2);
    f.pfnSetClipPlane = Some(d3d9_set_clip_plane);
    f.pfnGetInfo = Some(d3d9_get_info);
    f.pfnLock = Some(d3d9_lock);
    f.pfnUnlock = Some(d3d9_unlock);
    f.pfnCreateResource = Some(d3d9_create_resource);
    f.pfnDestroyResource = Some(d3d9_destroy_resource);
    f.pfnSetDisplayMode = Some(d3d9_set_display_mode);
    f.pfnPresent = Some(d3d9_present);
    f.pfnFlush = Some(d3d9_flush);
    f.pfnCreateVertexShaderFunc = Some(d3d9_create_vertex_shader_func);
    f.pfnDeleteVertexShaderFunc = Some(d3d9_delete_vertex_shader_func);
    f.pfnSetVertexShaderFunc = Some(d3d9_set_vertex_shader_func);
    f.pfnCreateVertexShaderDecl = Some(d3d9_create_vertex_shader_decl);
    f.pfnDeleteVertexShaderDecl = Some(d3d9_delete_vertex_shader_decl);
    f.pfnSetVertexShaderDecl = Some(d3d9_set_vertex_shader_decl);
    f.pfnSetVertexShaderConstI = Some(d3d9_set_vertex_shader_const_i);
    f.pfnSetVertexShaderConstB = Some(d3d9_set_vertex_shader_const_b);
    f.pfnSetScissorRect = Some(d3d9_set_scissor_rect);
    f.pfnSetStreamSource = Some(d3d9_set_stream_source);
    f.pfnSetStreamSourceFreq = Some(d3d9_set_stream_source_freq);
    f.pfnSetConvolutionKernelMono = Some(d3d9_noop_2);
    f.pfnComposeRects = Some(d3d9_noop_2);
    f.pfnBlt = Some(d3d9_blt);
    f.pfnColorFill = Some(d3d9_color_fill);
    f.pfnDepthFill = Some(d3d9_depth_fill);
    f.pfnCreateQuery = Some(d3d9_create_query);
    f.pfnDestroyQuery = Some(d3d9_destroy_query);
    f.pfnIssueQuery = Some(d3d9_issue_query);
    f.pfnGetQueryData = Some(d3d9_get_query_data);
    f.pfnSetRenderTarget = Some(d3d9_set_render_target);
    f.pfnSetDepthStencil = Some(d3d9_set_depth_stencil);
    f.pfnGenerateMipSubLevels = Some(d3d9_generate_mip_sublevels);
    f.pfnSetPixelShaderConstI = Some(d3d9_set_pixel_shader_const_i);
    f.pfnSetPixelShaderConstB = Some(d3d9_set_pixel_shader_const_b);
    f.pfnCreatePixelShader = Some(d3d9_create_pixel_shader);
    f.pfnDeletePixelShader = Some(d3d9_delete_pixel_shader);
    f.pfnDestroyDevice = Some(d3d9_destroy_device);
    f.pfnQueryResourceResidency = Some(d3d9_query_resource_residency);
    f.pfnOpenResource = Some(d3d9_open_resource);
    f.pfnLockAsync = Some(d3d9_lock_async);
    f.pfnUnlockAsync = Some(d3d9_unlock_async);
    f.pfnRename = Some(d3d9_rename);
    f.pfnResolveSharedResource = Some(d3d9_resolve_shared_resource);
    f.pfnDiscard = Some(d3d9_discard);
    f.pfnOfferResources = Some(d3d9_noop_2);
    f.pfnReclaimResources = Some(d3d9_noop_2);
    f.pfnCheckDirectFlipSupport = Some(d3d9_check_direct_flip_support);
    f.pfnCreateResource2 = Some(d3d9_create_resource2);

    S_OK
}

unsafe extern "system" fn d3d9_destroy_device(h_device: HANDLE) -> HRESULT {
    if !h_device.is_null() {
        let mut dev = Box::from_raw(h_device as *mut D3d9Device);
        dev.destroy_all_cached_objects();
    }
    S_OK
}

// ============================================================================
// Resource Lifecycle (`CreateResource`, `CreateResource2`, `OpenResource`, `DestroyResource`)
// ============================================================================

unsafe fn create_resource_common(
    dev: &mut D3d9Device,
    format: u32,
    pool: u32,
    p_surf_list: *const D3DDDI_SURFACEINFO,
    surf_count: u32,
    mip_levels: u32,
    h_rt_resource: HANDLE,
    flags: u32,
    flags2: u32,
) -> Result<HANDLE, HRESULT> {
    let fmt_info = d3d9_format_info(format);
    let count = surf_count.max(1) as usize;
    let mut subresources = Vec::with_capacity(count);
    let mut total_bytes = 0usize;

    let is_sysmem = pool == D3DDDIPOOL_SYSTEMMEM;
    let is_buffer = (flags & (D3DDDI_RF_VERTEXBUFFER | D3DDDI_RF_INDEXBUFFER)) != 0
        || format == D3DDDIFMT_VERTEXDATA
        || format == D3DDDIFMT_INDEX16
        || format == D3DDDIFMT_INDEX32;

    for i in 0..count {
        let (w, h, d, sys_ptr, sys_pitch, sys_slice) = if !p_surf_list.is_null() {
            let s = &*p_surf_list.add(i);
            (
                s.Width.max(1),
                if is_buffer { 1 } else { s.Height.max(1) },
                s.Depth.max(1),
                if is_sysmem && !s.pSysMem.is_null() {
                    s.pSysMem as *mut u8
                } else {
                    core::ptr::null_mut()
                },
                s.SysMemPitch,
                s.SysMemSlicePitch,
            )
        } else {
            (1, 1, 1, core::ptr::null_mut(), 0, 0)
        };
        let pitch = if is_buffer {
            w
        } else if sys_pitch > 0 {
            sys_pitch
        } else {
            calc_surface_pitch(fmt_info, w)
        };
        let size = if is_buffer {
            w as usize
        } else {
            let blocks_y = ((h + fmt_info.block_dim - 1) / fmt_info.block_dim) as usize;
            (pitch as usize) * blocks_y * (d as usize)
        };
        let slice_pitch = if sys_slice > 0 {
            sys_slice
        } else if d > 1 {
            (size / d as usize) as u32
        } else {
            size as u32
        };
        let offset = if sys_ptr.is_null() {
            let off = total_bytes;
            total_bytes = total_bytes.saturating_add(size);
            off
        } else {
            0
        };
        subresources.push(D3d9Subresource {
            width: w,
            height: h,
            depth: d,
            pitch,
            slice_pitch,
            offset,
            size,
            sys_mem_ptr: sys_ptr,
            rtv_handle: 0,
        });
    }

    let w0 = subresources[0].width;
    let h0 = subresources[0].height;
    let d0 = subresources[0].depth;

    let target = if is_buffer {
        PIPE_BUFFER
    } else if (flags & D3DDDI_RF_CUBEMAP) != 0 {
        PIPE_TEXTURE_CUBE
    } else if (flags & D3DDDI_RF_VOLUME) != 0 || d0 > 1 {
        PIPE_TEXTURE_3D
    } else {
        PIPE_TEXTURE_2D
    };

    let array_size = if target == PIPE_TEXTURE_CUBE { 6 } else { 1 };
    let eff_mips = if is_buffer {
        1
    } else if mip_levels > 0 {
        mip_levels
    } else {
        (count as u32 / array_size).max(1)
    };

    let mut cpu_mem = vec![0u8; total_bytes];
    // Copy any initial system memory supplied by caller for non-external-sysmem resources
    if !p_surf_list.is_null() {
        for i in 0..count {
            let s = &*p_surf_list.add(i);
            if subresources[i].sys_mem_ptr.is_null() && !s.pSysMem.is_null() && subresources[i].size > 0 {
                let dst = &mut cpu_mem[subresources[i].offset..subresources[i].offset + subresources[i].size];
                core::ptr::copy_nonoverlapping(s.pSysMem as *const u8, dst.as_mut_ptr(), dst.len());
            }
        }
    }

    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut host_res_id: u32 = 0;
    let mut owns_host_res = false;
    let mut attached_to_ctx = false;

    if !is_sysmem {
        let mut bind = 0u32;
        if is_buffer {
            if (flags & D3DDDI_RF_VERTEXBUFFER) != 0 {
                bind |= VIRGL_BIND_VERTEX_BUFFER;
            }
            if (flags & D3DDDI_RF_INDEXBUFFER) != 0 {
                bind |= VIRGL_BIND_INDEX_BUFFER;
            }
            if bind == 0 {
                bind = VIRGL_BIND_VERTEX_BUFFER;
            }
        } else if fmt_info.is_depth || (flags & D3DDDI_RF_ZBUFFER) != 0 {
            bind = VIRGL_BIND_DEPTH_STENCIL | VIRGL_BIND_SAMPLER_VIEW;
        } else {
            bind = VIRGL_BIND_SAMPLER_VIEW;
            if (flags & (D3DDDI_RF_RENDERTARGET | D3DDDI_RF_PRIMARY | D3DDDI_RF_SHAREDRESOURCE)) != 0
            {
                bind |= VIRGL_BIND_RENDER_TARGET | VIRGL_BIND_SCANOUT;
            }
        }

        let need_wddm_alloc = (flags
            & (D3DDDI_RF_PRIMARY | D3DDDI_RF_SHAREDRESOURCE | D3DDDI_RF_RENDERTARGET))
            != 0;

        // First create the VirGL 3D host resource so both local draws and cross-API DWM sharing use the same ID.
        if let Ok(rid) = escape_create_resource_3d_ex(
            dev.transport.as_mut(),
            dev.ctx_id,
            target,
            fmt_info.pipe_format as u32,
            bind,
            w0,
            h0,
            d0,
            array_size,
            eff_mips.saturating_sub(1),
            0,
        ) {
            host_res_id = rid;
            owns_host_res = true;
            if escape_attach_resource(dev.transport.as_mut(), dev.ctx_id, rid).is_ok() {
                attached_to_ctx = true;
            }
        }

        if need_wddm_alloc {
            if let Some(alloc_cb) = dev.callbacks.pfn_allocate_cb {
                let mut priv_data = ViogpuAllocationPrivateData {
                    target,
                    pipe_format: fmt_info.pipe_format as u32,
                    bind_flags: bind,
                    width: w0,
                    height: h0,
                    depth: d0,
                    array_size,
                    mip_levels: eff_mips,
                    sample_count: 0,
                    pitch: subresources[0].pitch,
                    is_primary: u32::from((flags & D3DDDI_RF_PRIMARY) != 0),
                    is_3d: 1,
                    byte_size: (total_bytes.max(4096)) as u64,
                    host_res_id,
                    ctx_id: dev.ctx_id,
                    ..ViogpuAllocationPrivateData::default()
                };
                let mut alloc_info = D3DDDI_ALLOCATIONINFO {
                    hAllocation: 0,
                    pSystemMem: core::ptr::null(),
                    pPrivateDriverData: (&mut priv_data as *mut ViogpuAllocationPrivateData) as PVOID,
                    PrivateDriverDataSize: size_of::<ViogpuAllocationPrivateData>() as u32,
                    VidPnSourceId: 0,
                    Flags: if (flags & D3DDDI_RF_PRIMARY) != 0 { 1 } else { 0 },
                };
                let mut req = D3DDDICB_ALLOCATE {
                    pPrivateDriverData: core::ptr::null(),
                    PrivateDriverDataSize: 0,
                    hResource: h_rt_resource,
                    hKMResource: 0,
                    NumAllocations: 1,
                    pAllocationInfo: &mut alloc_info,
                };
                if alloc_cb(dev.h_rt_device, &mut req) == S_OK {
                    km_alloc_handle = alloc_info.hAllocation;
                }
            }
        }

        // Upload initial SysMem to host if caller provided initial data
        if host_res_id != 0 && !p_surf_list.is_null() {
            for i in 0..count {
                let s = &*p_surf_list.add(i);
                if !s.pSysMem.is_null() && subresources[i].size > 0 {
                    let sr = &subresources[i];
                    let bx = VirtioGpuBox {
                        x: 0,
                        y: 0,
                        z: 0,
                        w: sr.width,
                        h: sr.height,
                        d: sr.depth,
                    };
                    let data = &cpu_mem[sr.offset..sr.offset + sr.size];
                    let _ = escape_transfer_to_host_3d(
                        dev.transport.as_mut(),
                        dev.ctx_id,
                        host_res_id,
                        bx,
                        0,
                        i as u32,
                        sr.pitch,
                        sr.slice_pitch,
                        data,
                    );
                }
            }
        }
    }

    let res = Box::new(D3d9Resource {
        h_rt_resource,
        km_alloc_handle,
        host_res_id,
        owns_host_res,
        attached_to_ctx,
        _format: format,
        fmt_info,
        _pool: pool,
        _flags: flags,
        _flags2: flags2,
        target,
        mip_levels: eff_mips,
        subresources,
        sv_handle: 0,
        cpu_mem,
        lock_subres: None,
        lock_readonly: false,
    });
    Ok(Box::into_raw(res) as HANDLE)
}

unsafe extern "system" fn d3d9_create_resource(
    h_device: HANDLE,
    args: *mut D3DDDIARG_CREATERESOURCE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    match create_resource_common(
        dev,
        a.Format,
        a.Pool,
        a.pSurfList,
        a.SurfCount,
        a.MipLevels,
        a.hResource,
        a.Flags,
        0,
    ) {
        Ok(h) => {
            a.hResource = h;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn d3d9_create_resource2(
    h_device: HANDLE,
    args: *mut D3DDDIARG_CREATERESOURCE2,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    match create_resource_common(
        dev,
        a.Format,
        a.Pool,
        a.pSurfList,
        a.SurfCount,
        a.MipLevels,
        a.hResource,
        a.Flags,
        a.Flags2,
    ) {
        Ok(h) => {
            a.hResource = h;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn d3d9_open_resource(
    h_device: HANDLE,
    args: *mut D3DDDIARG_OPENRESOURCE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut priv_data = ViogpuAllocationPrivateData::default();
    let mut has_priv = false;

    if a.NumAllocations > 0 && !a.pOpenAllocationInfo.is_null() {
        let info = &*a.pOpenAllocationInfo;
        km_alloc_handle = info.hAllocation;
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize) >= size_of::<ViogpuAllocationPrivateData>()
        {
            let p = core::ptr::read_unaligned(
                info.pPrivateDriverData as *const ViogpuAllocationPrivateData,
            );
            if p.magic == viogpu_abi::VIOGPU_ABI_MAGIC {
                priv_data = p;
                has_priv = true;
            }
        }
    }
    if !has_priv {
        return E_INVALIDARG;
    }

    let mut attached_to_ctx = false;
    if priv_data.host_res_id != 0
        && escape_attach_resource(dev.transport.as_mut(), dev.ctx_id, priv_data.host_res_id).is_ok()
    {
        attached_to_ctx = true;
    }

    let d3d_fmt = match priv_data.pipe_format {
        2 => D3DDDIFMT_X8R8G8B8,
        67 => D3DDDIFMT_A8B8G8R8,
        134 => D3DDDIFMT_X8B8G8R8,
        _ => D3DDDIFMT_A8R8G8B8,
    };
    let fmt_info = d3d9_format_info(d3d_fmt);
    let w = priv_data.width.max(1);
    let h = priv_data.height.max(1);
    let pitch = if priv_data.pitch > 0 {
        priv_data.pitch
    } else {
        calc_surface_pitch(fmt_info, w)
    };
    let size = calc_surface_bytes(fmt_info, w, h, 1);

    let res = Box::new(D3d9Resource {
        h_rt_resource: a.hResource,
        km_alloc_handle,
        host_res_id: priv_data.host_res_id,
        owns_host_res: false,
        attached_to_ctx,
        _format: d3d_fmt,
        fmt_info,
        _pool: D3DDDIPOOL_LOCALVIDMEM,
        _flags: D3DDDI_RF_SHAREDRESOURCE | D3DDDI_RF_RENDERTARGET | D3DDDI_RF_TEXTURE,
        _flags2: 0,
        target: priv_data.target,
        mip_levels: priv_data.mip_levels.max(1),
        subresources: vec![D3d9Subresource {
            width: w,
            height: h,
            depth: 1,
            pitch,
            slice_pitch: size as u32,
            offset: 0,
            size,
            sys_mem_ptr: core::ptr::null_mut(),
            rtv_handle: 0,
        }],
        sv_handle: 0,
        cpu_mem: vec![0u8; size],
        lock_subres: None,
        lock_readonly: false,
    });
    a.hResource = Box::into_raw(res) as HANDLE;
    S_OK
}

unsafe extern "system" fn d3d9_destroy_resource(
    h_device: HANDLE,
    h_resource: HANDLE,
) -> HRESULT {
    if h_device.is_null() || h_resource.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let res_ptr = h_resource as *mut D3d9Resource;

    // Unbind any dangling pointers on the device before freeing!
    for rt in &mut dev.render_targets {
        if rt.0 == res_ptr {
            rt.0 = core::ptr::null_mut();
            dev.fb_dirty = true;
        }
    }
    if dev.depth_stencil == res_ptr {
        dev.depth_stencil = core::ptr::null_mut();
        dev.fb_dirty = true;
    }
    for t in &mut dev.textures {
        if *t == res_ptr {
            *t = core::ptr::null_mut();
            dev.samplers_dirty = true;
        }
    }
    for st in &mut dev.streams {
        if st.res_ptr == res_ptr {
            st.res_ptr = core::ptr::null_mut();
        }
    }
    if dev.ib_res == res_ptr {
        dev.ib_res = core::ptr::null_mut();
    }

    let res = Box::from_raw(res_ptr);

    if res.sv_handle != 0 {
        dev.encoder
            .destroy_object(VirglObjectType::SamplerView, res.sv_handle);
    }
    for sr in &res.subresources {
        if sr.rtv_handle != 0 {
            dev.encoder
                .destroy_object(VirglObjectType::Surface, sr.rtv_handle);
        }
    }
    if res.host_res_id != 0 {
        dev.flush_virgl(false);
        if res.attached_to_ctx {
            let _ = escape_detach_resource(dev.transport.as_mut(), dev.ctx_id, res.host_res_id);
        }
        if res.owns_host_res {
            let _ = escape_destroy_resource(dev.transport.as_mut(), dev.ctx_id, res.host_res_id);
        }
    }

    if res.km_alloc_handle != 0 {
        if let Some(dealloc) = dev.callbacks.pfn_deallocate_cb {
            let req = if !res.h_rt_resource.is_null() {
                D3DDDICB_DEALLOCATE {
                    hResource: res.h_rt_resource,
                    NumAllocations: 0,
                    HandleList: core::ptr::null(),
                }
            } else {
                D3DDDICB_DEALLOCATE {
                    hResource: core::ptr::null_mut(),
                    NumAllocations: 1,
                    HandleList: &res.km_alloc_handle,
                }
            };
            let _ = dealloc(dev.h_rt_device, &req);
        }
    }
    S_OK
}

// ============================================================================
// Lock / Unlock & Async Lock
// ============================================================================

unsafe fn lock_resource_common(
    dev: &mut D3d9Device,
    h_resource: HANDLE,
    subres: u32,
    readonly: bool,
    writeonly_or_discard: bool,
    range_valid: bool,
    area_valid: bool,
    region: D3DDDIARG_LOCK_REGION,
) -> Result<(PVOID, UINT, UINT), HRESULT> {
    if h_resource.is_null() {
        return Err(E_INVALIDARG);
    }
    let res = &mut *(h_resource as *mut D3d9Resource);
    let idx = (subres as usize).min(res.subresources.len().saturating_sub(1));
    if res.subresources.is_empty() {
        return Err(E_INVALIDARG);
    }
    let sr = res.subresources[idx].clone();

    if res.host_res_id != 0 && !writeonly_or_discard && sr.size > 0 {
        dev.flush_virgl(true);
        let bx = VirtioGpuBox {
            x: 0,
            y: 0,
            z: 0,
            w: sr.width,
            h: sr.height,
            d: sr.depth,
        };
        let dst = &mut res.cpu_mem[sr.offset..sr.offset + sr.size];
        let _ = escape_transfer_from_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            res.host_res_id,
            bx,
            0,
            idx as u32,
            sr.pitch,
            sr.slice_pitch,
            dst,
        );
    }

    let mut byte_off = 0usize;
    if range_valid {
        byte_off = byte_off.saturating_add(region.Range.Offset as usize);
    } else if area_valid {
        let top = (region.Area.top.max(0) as u32) / res.fmt_info.block_dim;
        let left = (region.Area.left.max(0) as u32) / res.fmt_info.block_dim;
        byte_off = byte_off
            .saturating_add((top as usize) * (sr.pitch as usize))
            .saturating_add((left as usize) * (res.fmt_info.bytes_per_block as usize));
    }
    res.lock_subres = Some(idx as u32);
    res.lock_readonly = readonly;
    let ptr = if !sr.sys_mem_ptr.is_null() {
        sr.sys_mem_ptr.add(byte_off.min(sr.size)) as PVOID
    } else if res.cpu_mem.is_empty() {
        core::ptr::null_mut()
    } else {
        let clamped = sr.offset.saturating_add(byte_off).min(res.cpu_mem.len());
        res.cpu_mem.as_mut_ptr().add(clamped) as PVOID
    };
    Ok((ptr, sr.pitch, sr.slice_pitch))
}

unsafe fn unlock_resource_common(dev: &mut D3d9Device, h_resource: HANDLE, subres: u32) -> HRESULT {
    if h_resource.is_null() {
        return S_OK;
    }
    let res = &mut *(h_resource as *mut D3d9Resource);
    let readonly = res.lock_readonly;
    let idx = res
        .lock_subres
        .take()
        .unwrap_or(subres)
        .min(res.subresources.len().saturating_sub(1) as u32) as usize;
    if !readonly && res.host_res_id != 0 && idx < res.subresources.len() {
        let sr = &res.subresources[idx];
        if sr.size > 0 {
            let data = &res.cpu_mem[sr.offset..sr.offset + sr.size];
            if sr.size <= 40 * 1024 {
                dev.encoder.resource_inline_write(
                    res.host_res_id,
                    idx as u32,
                    0,
                    sr.pitch,
                    sr.slice_pitch,
                    0,
                    0,
                    0,
                    sr.width,
                    sr.height,
                    sr.depth,
                    data,
                );
                dev.maybe_flush_buffer();
            } else {
                dev.flush_virgl(false);
                let bx = VirtioGpuBox {
                    x: 0,
                    y: 0,
                    z: 0,
                    w: sr.width,
                    h: sr.height,
                    d: sr.depth,
                };
                let _ = escape_transfer_to_host_3d(
                    dev.transport.as_mut(),
                    dev.ctx_id,
                    res.host_res_id,
                    bx,
                    0,
                    idx as u32,
                    sr.pitch,
                    sr.slice_pitch,
                    data,
                );
            }
        }
    }
    S_OK
}

unsafe extern "system" fn d3d9_lock(h_device: HANDLE, args: *mut D3DDDIARG_LOCK) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    if (a.Flags & D3DDDI_LOCK_NOTIFYONLY) != 0 {
        return S_OK;
    }
    let readonly = (a.Flags & D3DDDI_LOCK_READONLY) != 0;
    let skip_readback =
        (a.Flags & (D3DDDI_LOCK_WRITEONLY | D3DDDI_LOCK_DISCARD | D3DDDI_LOCK_NOOVERWRITE)) != 0;
    match lock_resource_common(
        dev,
        a.hResource,
        a.SubResourceIndex,
        readonly,
        skip_readback,
        (a.Flags & D3DDDI_LOCK_RANGEVALID) != 0,
        (a.Flags & D3DDDI_LOCK_AREAVALID) != 0,
        a.Region,
    ) {
        Ok((ptr, pitch, slice)) => {
            a.pSurfData = ptr;
            a.Pitch = pitch;
            a.SlicePitch = slice;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn d3d9_unlock(h_device: HANDLE, args: *const D3DDDIARG_UNLOCK) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if (a.Flags & 1) != 0 {
        return S_OK;
    }
    unlock_resource_common(dev, a.hResource, a.SubResourceIndex)
}

unsafe extern "system" fn d3d9_lock_async(
    h_device: HANDLE,
    args: *mut D3DDDIARG_LOCKASYNC,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    if (a.Flags & D3DDDI_LOCKASYNC_NOTIFYONLY) != 0 {
        return S_OK;
    }
    let skip_readback =
        (a.Flags & (D3DDDI_LOCKASYNC_DISCARD | D3DDDI_LOCKASYNC_NOOVERWRITE)) != 0;
    match lock_resource_common(
        dev,
        a.hResource,
        a.SubResourceIndex,
        false,
        skip_readback,
        (a.Flags & D3DDDI_LOCKASYNC_RANGEVALID) != 0,
        (a.Flags & D3DDDI_LOCKASYNC_AREAVALID) != 0,
        a.Region,
    ) {
        Ok((ptr, pitch, slice)) => {
            a.pSurfData = ptr;
            a.Pitch = pitch;
            a.SlicePitch = slice;
            a.hCookie = a.hResource;
            a.GpuVirtualAddress = 0;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn d3d9_unlock_async(
    h_device: HANDLE,
    args: *const D3DDDIARG_UNLOCKASYNC,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if (a.Flags & 1) != 0 {
        return S_OK;
    }
    unlock_resource_common(dev, a.hResource, a.SubResourceIndex)
}

unsafe extern "system" fn d3d9_rename(_h_device: HANDLE, _args: *const D3DDDIARG_RENAME) -> HRESULT {
    S_OK
}

// ============================================================================
// Render Targets, Viewport, Scissor, Clear, ColorFill, Blt, TexBlt, Present
// ============================================================================

unsafe extern "system" fn d3d9_set_render_target(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETRENDERTARGET,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let idx = a.RenderTargetIndex as usize;
    if idx < 4 {
        dev.render_targets[idx] = (a.hRenderTarget as *mut D3d9Resource, a.SubResourceIndex);
        dev.fb_dirty = true;
        if idx == 0 && !a.hRenderTarget.is_null() {
            let res = &*(a.hRenderTarget as *const D3d9Resource);
            let sub = (a.SubResourceIndex as usize).min(res.subresources.len().saturating_sub(1));
            if let Some(sr) = res.subresources.get(sub) {
                dev.viewport = D3DDDIARG_VIEWPORTINFO {
                    X: 0,
                    Y: 0,
                    Width: sr.width,
                    Height: sr.height,
                };
                dev.vp_dirty = true;
            }
        }
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_depth_stencil(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETDEPTHSTENCIL,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    dev.depth_stencil = (*args).hZBuffer as *mut D3d9Resource;
    dev.fb_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_viewport(
    h_device: HANDLE,
    args: *const D3DDDIARG_VIEWPORTINFO,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    dev.viewport = *args;
    dev.vp_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_zrange(
    h_device: HANDLE,
    args: *const D3DDDIARG_ZRANGE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    dev.z_range = *args;
    dev.vp_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_scissor_rect(
    h_device: HANDLE,
    rect: *const D3DDDI_RECT,
) -> HRESULT {
    if h_device.is_null() || rect.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    dev.scissor = *rect;
    dev.scissor_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_clear(
    h_device: HANDLE,
    args: *const D3DDDIARG_CLEAR,
    num_rects: UINT,
    p_rects: *const D3DDDI_RECT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let mut buffers = 0u32;
    if (a.Flags & D3DCLEAR_TARGET) != 0 {
        buffers |= PIPE_CLEAR_COLOR0;
    }
    if (a.Flags & D3DCLEAR_ZBUFFER) != 0 {
        buffers |= PIPE_CLEAR_DEPTH;
    }
    if (a.Flags & D3DCLEAR_STENCIL) != 0 {
        buffers |= PIPE_CLEAR_STENCIL;
    }
    if buffers == 0 {
        return S_OK;
    }
    let rgba = d3dcolor_to_rgba(a.FillColor);
    dev.sync_framebuffer();
    dev.sync_viewport_and_scissor();

    if num_rects > 0 && !p_rects.is_null() {
        let prev_scissor_en = dev.rs(D3DDDIRS_SCISSORTESTENABLE);
        dev.render_states.insert(D3DDDIRS_SCISSORTESTENABLE, 1);
        dev.raster_dirty = true;
        dev.sync_pipeline_states();
        for i in 0..(num_rects as usize) {
            let r = &*p_rects.add(i);
            let sc = VirglScissor {
                minx: r.left.max(0).min(u16::MAX as i32) as u16,
                miny: r.top.max(0).min(u16::MAX as i32) as u16,
                maxx: r.right.max(0).min(u16::MAX as i32) as u16,
                maxy: r.bottom.max(0).min(u16::MAX as i32) as u16,
            };
            dev.encoder.set_scissor_state(0, &[sc]);
            dev.encoder
                .clear(buffers, rgba, a.FillDepth as f64, a.FillStencil);
        }
        dev.render_states
            .insert(D3DDDIRS_SCISSORTESTENABLE, prev_scissor_en);
        dev.raster_dirty = true;
        dev.scissor_dirty = true;
    } else {
        dev.sync_pipeline_states();
        dev.encoder
            .clear(buffers, rgba, a.FillDepth as f64, a.FillStencil);
    }
    dev.maybe_flush_buffer();
    S_OK
}

unsafe extern "system" fn d3d9_color_fill(
    h_device: HANDLE,
    args: *const D3DDDIARG_COLORFILL,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hResource.is_null() {
        return S_OK;
    }
    let res = &mut *(a.hResource as *mut D3d9Resource);
    let sub = (a.SubResourceIndex as usize).min(res.subresources.len().saturating_sub(1));
    if res.host_res_id == 0 {
        return S_OK;
    }
    let surf_h = dev.ensure_rtv_surface(res, sub);
    if surf_h == 0 {
        return S_OK;
    }
    let rgba = d3dcolor_to_rgba(a.Color);
    let prev_scissor_en = dev.rs(D3DDDIRS_SCISSORTESTENABLE);
    dev.render_states.insert(D3DDDIRS_SCISSORTESTENABLE, 1);
    dev.raster_dirty = true;
    dev.sync_pipeline_states();
    dev.encoder.set_framebuffer_state(0, &[surf_h]);
    let sc = VirglScissor {
        minx: a.DstRect.left.max(0).min(u16::MAX as i32) as u16,
        miny: a.DstRect.top.max(0).min(u16::MAX as i32) as u16,
        maxx: a.DstRect.right.max(0).min(u16::MAX as i32) as u16,
        maxy: a.DstRect.bottom.max(0).min(u16::MAX as i32) as u16,
    };
    dev.encoder.set_scissor_state(0, &[sc]);
    dev.encoder.clear(PIPE_CLEAR_COLOR0, rgba, 0.0, 0);
    dev.render_states
        .insert(D3DDDIRS_SCISSORTESTENABLE, prev_scissor_en);
    dev.raster_dirty = true;
    dev.fb_dirty = true;
    dev.scissor_dirty = true;
    dev.maybe_flush_buffer();
    S_OK
}

unsafe extern "system" fn d3d9_depth_fill(
    h_device: HANDLE,
    args: *const D3DDDIARG_DEPTHFILL,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hResource.is_null() {
        return S_OK;
    }
    let res = &mut *(a.hResource as *mut D3d9Resource);
    let sub = (a.SubResourceIndex as usize).min(res.subresources.len().saturating_sub(1));
    if res.host_res_id == 0 {
        return S_OK;
    }
    let surf_h = dev.ensure_rtv_surface(res, sub);
    if surf_h != 0 {
        dev.encoder.set_framebuffer_state(surf_h, &[]);
        dev.encoder.clear(
            PIPE_CLEAR_DEPTH | PIPE_CLEAR_STENCIL,
            [0.0; 4],
            (a.Depth as f64) / 16777215.0,
            0,
        );
        dev.fb_dirty = true;
    }
    S_OK
}

unsafe extern "system" fn d3d9_blt(h_device: HANDLE, args: *const D3DDDIARG_BLT) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hSrcResource.is_null() || a.hDstResource.is_null() {
        return S_OK;
    }
    let src = &mut *(a.hSrcResource as *mut D3d9Resource);
    let dst = &mut *(a.hDstResource as *mut D3d9Resource);
    let src_sub = (a.SrcSubResourceIndex as usize).min(src.subresources.len().saturating_sub(1));
    let dst_sub = (a.DstSubResourceIndex as usize).min(dst.subresources.len().saturating_sub(1));
    let s_sr = &src.subresources[src_sub];
    let d_sr = &dst.subresources[dst_sub];

    let sx = a.SrcRect.left.max(0) as u32;
    let sy = a.SrcRect.top.max(0) as u32;
    let sw = if a.SrcRect.right > a.SrcRect.left {
        (a.SrcRect.right - a.SrcRect.left) as u32
    } else {
        s_sr.width
    };
    let sh = if a.SrcRect.bottom > a.SrcRect.top {
        (a.SrcRect.bottom - a.SrcRect.top) as u32
    } else {
        s_sr.height
    };
    let dx = a.DstRect.left.max(0) as u32;
    let dy = a.DstRect.top.max(0) as u32;
    let dw = if a.DstRect.right > a.DstRect.left {
        (a.DstRect.right - a.DstRect.left) as u32
    } else {
        d_sr.width
    };
    let dh = if a.DstRect.bottom > a.DstRect.top {
        (a.DstRect.bottom - a.DstRect.top) as u32
    } else {
        d_sr.height
    };

    if src.host_res_id != 0 && dst.host_res_id != 0 {
        let filter = if (a.Flags & 0x2) != 0 {
            PipeTexFilter::Linear
        } else {
            PipeTexFilter::Nearest
        };
        let mask = if dst.fmt_info.is_depth {
            if dst.fmt_info.has_stencil {
                0x30
            } else {
                0x10
            }
        } else {
            0x0F
        };
        let blit = VirglBlitInfo {
            mask,
            filter,
            scissor_enable: false,
            alpha_blend: false,
            scissor: VirglScissor {
                minx: 0,
                miny: 0,
                maxx: 0,
                maxy: 0,
            },
            dst_res_handle: dst.host_res_id,
            dst_level: dst_sub as u32,
            dst_format: dst.fmt_info.pipe_format,
            dst_x: dx,
            dst_y: dy,
            dst_z: 0,
            dst_w: dw,
            dst_h: dh,
            dst_d: 1,
            src_res_handle: src.host_res_id,
            src_level: src_sub as u32,
            src_format: src.fmt_info.pipe_format,
            src_x: sx,
            src_y: sy,
            src_z: 0,
            src_w: sw,
            src_h: sh,
            src_d: 1,
        };
        dev.encoder.blit(&blit);
        dev.maybe_flush_buffer();
    } else if src.host_res_id != 0 && dst.host_res_id == 0 {
        // GPU -> SysMem (`GetRenderTargetData`)
        dev.flush_virgl(true);
        let bx = VirtioGpuBox {
            x: sx,
            y: sy,
            z: 0,
            w: sw.min(s_sr.width.saturating_sub(sx)),
            h: sh.min(s_sr.height.saturating_sub(sy)),
            d: 1,
        };
        let dst_off = ((dy / dst.fmt_info.block_dim) as usize) * (d_sr.pitch as usize)
            + ((dx / dst.fmt_info.block_dim) as usize) * (dst.fmt_info.bytes_per_block as usize);
        let out: &mut [u8] = if !d_sr.sys_mem_ptr.is_null() {
            let full = core::slice::from_raw_parts_mut(d_sr.sys_mem_ptr, d_sr.size);
            &mut full[dst_off.min(d_sr.size)..]
        } else {
            let full = &mut dst.cpu_mem[d_sr.offset..d_sr.offset + d_sr.size];
            &mut full[dst_off.min(d_sr.size)..]
        };
        let _ = escape_transfer_from_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            src.host_res_id,
            bx,
            0,
            src_sub as u32,
            d_sr.pitch,
            d_sr.slice_pitch,
            out,
        );
    } else if src.host_res_id == 0 && dst.host_res_id != 0 {
        // SysMem -> GPU (`UpdateSurface`)
        let bx = VirtioGpuBox {
            x: dx,
            y: dy,
            z: 0,
            w: sw.min(d_sr.width.saturating_sub(dx)),
            h: sh.min(d_sr.height.saturating_sub(dy)),
            d: 1,
        };
        let src_off = ((sy / src.fmt_info.block_dim) as usize) * (s_sr.pitch as usize)
            + ((sx / src.fmt_info.block_dim) as usize) * (src.fmt_info.bytes_per_block as usize);
        let data: &[u8] = if !s_sr.sys_mem_ptr.is_null() {
            let full = core::slice::from_raw_parts(s_sr.sys_mem_ptr, s_sr.size);
            &full[src_off.min(s_sr.size)..]
        } else {
            let full = &src.cpu_mem[s_sr.offset..s_sr.offset + s_sr.size];
            &full[src_off.min(s_sr.size)..]
        };
        let _ = escape_transfer_to_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            dst.host_res_id,
            bx,
            0,
            dst_sub as u32,
            s_sr.pitch,
            s_sr.slice_pitch,
            data,
        );
    }
    S_OK
}

unsafe extern "system" fn d3d9_tex_blt(h_device: HANDLE, args: *const D3DDDIARG_TEXBLT) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hSrcResource.is_null() || a.hDstResource.is_null() {
        return S_OK;
    }
    let src = &*(a.hSrcResource as *const D3d9Resource);
    let dst = &*(a.hDstResource as *const D3d9Resource);
    let levels = src.subresources.len().min(dst.subresources.len());
    for lvl in 0..levels {
        let s_sr = &src.subresources[lvl];
        let d_sr = &dst.subresources[lvl];
        let (sx, sy, sw, sh, dx, dy) = if lvl == 0
            && (a.SrcRect.right > a.SrcRect.left)
            && (a.SrcRect.bottom > a.SrcRect.top)
        {
            (
                a.SrcRect.left.max(0) as u32,
                a.SrcRect.top.max(0) as u32,
                (a.SrcRect.right - a.SrcRect.left) as u32,
                (a.SrcRect.bottom - a.SrcRect.top) as u32,
                a.DstPoint.x.max(0) as u32,
                a.DstPoint.y.max(0) as u32,
            )
        } else {
            (0, 0, s_sr.width.min(d_sr.width), s_sr.height.min(d_sr.height), 0, 0)
        };
        if src.host_res_id != 0 && dst.host_res_id != 0 {
            dev.encoder.resource_copy_region(
                dst.host_res_id,
                lvl as u32,
                dx,
                dy,
                a.CubeMapFace,
                src.host_res_id,
                lvl as u32,
                sx,
                sy,
                a.CubeMapFace,
                sw,
                sh,
                1,
            );
        } else if src.host_res_id == 0 && dst.host_res_id != 0 {
            let bx = VirtioGpuBox {
                x: dx,
                y: dy,
                z: a.CubeMapFace,
                w: sw,
                h: sh,
                d: 1,
            };
            let src_off = ((sy / src.fmt_info.block_dim) as usize) * (s_sr.pitch as usize)
                + ((sx / src.fmt_info.block_dim) as usize) * (src.fmt_info.bytes_per_block as usize);
            let data: &[u8] = if !s_sr.sys_mem_ptr.is_null() {
                let full = core::slice::from_raw_parts(s_sr.sys_mem_ptr, s_sr.size);
                &full[src_off.min(s_sr.size)..]
            } else {
                let full = &src.cpu_mem[s_sr.offset..s_sr.offset + s_sr.size];
                &full[src_off.min(s_sr.size)..]
            };
            let _ = escape_transfer_to_host_3d(
                dev.transport.as_mut(),
                dev.ctx_id,
                dst.host_res_id,
                bx,
                0,
                lvl as u32,
                s_sr.pitch,
                s_sr.slice_pitch,
                data,
            );
        }
    }
    dev.maybe_flush_buffer();
    S_OK
}

unsafe extern "system" fn d3d9_vol_blt(
    h_device: HANDLE,
    args: *const D3DDDIARG_VOLUMEBLT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hSrcResource.is_null() || a.hDstResource.is_null() {
        return S_OK;
    }
    let src = &*(a.hSrcResource as *const D3d9Resource);
    let dst = &*(a.hDstResource as *const D3d9Resource);
    let w = a.SrcBox.Right.saturating_sub(a.SrcBox.Left).max(1);
    let h = a.SrcBox.Bottom.saturating_sub(a.SrcBox.Top).max(1);
    let d = a.SrcBox.Back.saturating_sub(a.SrcBox.Front).max(1);
    if src.host_res_id != 0 && dst.host_res_id != 0 {
        dev.encoder.resource_copy_region(
            dst.host_res_id,
            0,
            a.DstX,
            a.DstY,
            a.DstZ,
            src.host_res_id,
            0,
            a.SrcBox.Left,
            a.SrcBox.Top,
            a.SrcBox.Front,
            w,
            h,
            d,
        );
    } else if src.host_res_id == 0 && dst.host_res_id != 0 && !src.subresources.is_empty() {
        let s_sr = &src.subresources[0];
        let bx = VirtioGpuBox {
            x: a.DstX,
            y: a.DstY,
            z: a.DstZ,
            w,
            h,
            d,
        };
        let data: &[u8] = if !s_sr.sys_mem_ptr.is_null() {
            core::slice::from_raw_parts(s_sr.sys_mem_ptr, s_sr.size)
        } else {
            &src.cpu_mem
        };
        let _ = escape_transfer_to_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            dst.host_res_id,
            bx,
            0,
            0,
            s_sr.pitch,
            s_sr.slice_pitch,
            data,
        );
    }
    S_OK
}

unsafe extern "system" fn d3d9_buf_blt(
    h_device: HANDLE,
    args: *const D3DDDIARG_BUFFERBLT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    if a.hSrcResource.is_null() || a.hDstResource.is_null() || a.SrcRange.Size == 0 {
        return S_OK;
    }
    let src = &*(a.hSrcResource as *const D3d9Resource);
    let dst = &*(a.hDstResource as *const D3d9Resource);
    if src.host_res_id != 0 && dst.host_res_id != 0 {
        dev.encoder.resource_copy_region(
            dst.host_res_id,
            0,
            a.Offset,
            0,
            0,
            src.host_res_id,
            0,
            a.SrcRange.Offset,
            0,
            0,
            a.SrcRange.Size,
            1,
            1,
        );
    }
    S_OK
}

unsafe fn present_common(
    dev: &mut D3d9Device,
    h_src: HANDLE,
    src_sub: u32,
    h_dst: HANDLE,
    dst_sub: u32,
) -> HRESULT {
    let mut src_alloc: D3DKMT_HANDLE = 0;
    let mut dst_alloc: D3DKMT_HANDLE = 0;

    if !h_src.is_null() {
        let src = &*(h_src as *const D3d9Resource);
        src_alloc = src.km_alloc_handle;
        if !h_dst.is_null() {
            let dst = &*(h_dst as *const D3d9Resource);
            dst_alloc = dst.km_alloc_handle;
            if src.host_res_id != 0 && dst.host_res_id != 0 && src.host_res_id != dst.host_res_id {
                let s_sr = &src.subresources
                    [(src_sub as usize).min(src.subresources.len().saturating_sub(1))];
                let d_sr = &dst.subresources
                    [(dst_sub as usize).min(dst.subresources.len().saturating_sub(1))];
                let blit = VirglBlitInfo {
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
                    dst_res_handle: dst.host_res_id,
                    dst_level: dst_sub,
                    dst_format: dst.fmt_info.pipe_format,
                    dst_x: 0,
                    dst_y: 0,
                    dst_z: 0,
                    dst_w: d_sr.width,
                    dst_h: d_sr.height,
                    dst_d: 1,
                    src_res_handle: src.host_res_id,
                    src_level: src_sub,
                    src_format: src.fmt_info.pipe_format,
                    src_x: 0,
                    src_y: 0,
                    src_z: 0,
                    src_w: s_sr.width,
                    src_h: s_sr.height,
                    src_d: 1,
                };
                dev.encoder.blit(&blit);
            }
        }
    }

    dev.flush_virgl(true);

    if src_alloc != 0 && !dev.wddm_ctx.is_null() {
        if let Some(present_cb) = dev.callbacks.pfn_present_cb {
            let mut cb = D3DDDICB_PRESENT {
                hSrcAllocation: src_alloc,
                hDstAllocation: dst_alloc,
                hContext: dev.wddm_ctx,
                BroadcastContextCount: 0,
                BroadcastContext: [core::ptr::null_mut(); D3DDDI_MAX_BROADCAST_CONTEXT],
            };
            let _ = present_cb(dev.h_rt_device, (&mut cb as *mut D3DDDICB_PRESENT) as PVOID);
        }
    }
    S_OK
}

unsafe extern "system" fn d3d9_present(
    h_device: HANDLE,
    args: *const D3DDDIARG_PRESENT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    present_common(
        dev,
        a.hSrcResource,
        a.SrcSubResourceIndex,
        a.hDstResource,
        a.DstSubResourceIndex,
    )
}

unsafe extern "system" fn d3d9_flush(h_device: HANDLE) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        dev.flush_virgl(false);
    }
    S_OK
}

// ============================================================================
// Shaders, Declarations, Constants, States, Streams, Draws
// ============================================================================

unsafe extern "system" fn d3d9_create_vertex_shader_decl(
    _h_device: HANDLE,
    args: *mut D3DDDIARG_CREATEVERTEXSHADERDECL,
    p_elems: *const D3DDDIVERTEXELEMENT,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let a = &mut *args;
    let elems = if !p_elems.is_null() && a.NumVertexElements > 0 {
        core::slice::from_raw_parts(p_elems, a.NumVertexElements as usize).to_vec()
    } else {
        Vec::new()
    };
    let decl = Box::new(D3d9VertexDecl { elements: elems });
    a.ShaderHandle = Box::into_raw(decl) as HANDLE;
    S_OK
}

unsafe extern "system" fn d3d9_delete_vertex_shader_decl(
    h_device: HANDLE,
    h_decl: HANDLE,
) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        if dev.vdecl == h_decl as *mut D3d9VertexDecl {
            dev.vdecl = core::ptr::null_mut();
        }
    }
    if !h_decl.is_null() {
        drop(Box::from_raw(h_decl as *mut D3d9VertexDecl));
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_vertex_shader_decl(
    h_device: HANDLE,
    h_decl: HANDLE,
) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        dev.vdecl = h_decl as *mut D3d9VertexDecl;
    }
    S_OK
}

unsafe extern "system" fn d3d9_create_vertex_shader_func(
    h_device: HANDLE,
    args: *mut D3DDDIARG_CREATEVERTEXSHADERFUNC,
    p_code: *const UINT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_code.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    let dword_count = (a.Size as usize) / 4;
    let tokens = core::slice::from_raw_parts(p_code, dword_count);
    let translated = match translate_dx9_to_tgsi(tokens) {
        Ok(t) => t,
        Err(_) => return E_INVALIDARG,
    };
    let handle = dev.alloc_obj_handle();
    dev.encoder
        .create_shader(handle, PipeShaderType::Vertex, &translated.tgsi, translated.num_tokens);
    let sh = Box::new(D3d9Shader {
        translated,
        virgl_handle: handle,
    });
    a.ShaderHandle = Box::into_raw(sh) as HANDLE;
    S_OK
}

unsafe extern "system" fn d3d9_delete_vertex_shader_func(
    h_device: HANDLE,
    h_shader: HANDLE,
) -> HRESULT {
    if !h_device.is_null() && !h_shader.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        let sh = Box::from_raw(h_shader as *mut D3d9Shader);
        if dev.vs == h_shader as *mut D3d9Shader {
            dev.vs = core::ptr::null_mut();
        }
        if dev.bound_vs == sh.virgl_handle {
            dev.bound_vs = 0;
        }
        if sh.virgl_handle != 0 {
            dev.encoder
                .destroy_object(VirglObjectType::Shader, sh.virgl_handle);
        }
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_vertex_shader_func(
    h_device: HANDLE,
    h_shader: HANDLE,
) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        dev.vs = h_shader as *mut D3d9Shader;
        dev.vs_const_dirty = true;
    }
    S_OK
}

unsafe extern "system" fn d3d9_create_pixel_shader(
    h_device: HANDLE,
    args: *mut D3DDDIARG_CREATEPIXELSHADER,
    p_code: *const UINT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_code.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    let dword_count = (a.CodeSize as usize) / 4;
    let tokens = core::slice::from_raw_parts(p_code, dword_count);
    let translated = match translate_dx9_to_tgsi(tokens) {
        Ok(t) => t,
        Err(_) => return E_INVALIDARG,
    };
    let handle = dev.alloc_obj_handle();
    dev.encoder
        .create_shader(handle, PipeShaderType::Fragment, &translated.tgsi, translated.num_tokens);
    let sh = Box::new(D3d9Shader {
        translated,
        virgl_handle: handle,
    });
    a.ShaderHandle = Box::into_raw(sh) as HANDLE;
    S_OK
}

unsafe extern "system" fn d3d9_delete_pixel_shader(
    h_device: HANDLE,
    h_shader: HANDLE,
) -> HRESULT {
    if !h_device.is_null() && !h_shader.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        let sh = Box::from_raw(h_shader as *mut D3d9Shader);
        if dev.ps == h_shader as *mut D3d9Shader {
            dev.ps = core::ptr::null_mut();
        }
        if dev.bound_ps == sh.virgl_handle {
            dev.bound_ps = 0;
        }
        if sh.virgl_handle != 0 {
            dev.encoder
                .destroy_object(VirglObjectType::Shader, sh.virgl_handle);
        }
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_pixel_shader(h_device: HANDLE, h_shader: HANDLE) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        dev.ps = h_shader as *mut D3d9Shader;
        dev.ps_const_dirty = true;
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_vertex_shader_const(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETVERTEXSHADERCONST,
    p_data: *const c_void,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data as *const [f32; 4], a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.vs_const_f.len() {
            dev.vs_const_f[reg] = val;
        }
    }
    dev.vs_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_vertex_shader_const_i(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETVERTEXSHADERCONST,
    p_data: *const i32,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data as *const [i32; 4], a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.vs_const_i.len() {
            dev.vs_const_i[reg] = val;
        }
    }
    dev.vs_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_vertex_shader_const_b(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETVERTEXSHADERCONST,
    p_data: *const BOOL,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data, a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.vs_const_b.len() {
            dev.vs_const_b[reg] = u32::from(val != 0);
        }
    }
    dev.vs_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_pixel_shader_const(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETPIXELSHADERCONST,
    p_data: *const f32,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data as *const [f32; 4], a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.ps_const_f.len() {
            dev.ps_const_f[reg] = val;
        }
    }
    dev.ps_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_pixel_shader_const_i(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETPIXELSHADERCONST,
    p_data: *const i32,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data as *const [i32; 4], a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.ps_const_i.len() {
            dev.ps_const_i[reg] = val;
        }
    }
    dev.ps_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_pixel_shader_const_b(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETPIXELSHADERCONST,
    p_data: *const BOOL,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || p_data.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let src = core::slice::from_raw_parts(p_data, a.Count as usize);
    for (i, &val) in src.iter().enumerate() {
        let reg = (a.Register as usize) + i;
        if reg < dev.ps_const_b.len() {
            dev.ps_const_b[reg] = u32::from(val != 0);
        }
    }
    dev.ps_const_dirty = true;
    S_OK
}

unsafe extern "system" fn d3d9_set_render_state(
    h_device: HANDLE,
    args: *const D3DDDIARG_RENDERSTATE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    dev.render_states.insert(a.State, a.Value);
    match a.State {
        D3DDDIRS_ALPHABLENDENABLE
        | D3DDDIRS_SRCBLEND
        | D3DDDIRS_DESTBLEND
        | D3DDDIRS_BLENDOP
        | D3DDDIRS_SEPARATEALPHABLENDENABLE
        | D3DDDIRS_SRCBLENDALPHA
        | D3DDDIRS_DESTBLENDALPHA
        | D3DDDIRS_BLENDOPALPHA
        | D3DDDIRS_COLORWRITEENABLE
        | D3DDDIRS_COLORWRITEENABLE1
        | D3DDDIRS_COLORWRITEENABLE2
        | D3DDDIRS_COLORWRITEENABLE3 => dev.blend_dirty = true,
        D3DDDIRS_BLENDFACTOR => dev.blend_factor_dirty = true,
        D3DDDIRS_CULLMODE
        | D3DDDIRS_FILLMODE
        | D3DDDIRS_SHADEMODE
        | D3DDDIRS_SCISSORTESTENABLE
        | D3DDDIRS_DEPTHBIAS
        | D3DDDIRS_SLOPESCALEDEPTHBIAS => dev.raster_dirty = true,
        D3DDDIRS_ZENABLE
        | D3DDDIRS_ZWRITEENABLE
        | D3DDDIRS_ZFUNC
        | D3DDDIRS_ALPHATESTENABLE
        | D3DDDIRS_ALPHAFUNC
        | D3DDDIRS_ALPHAREF
        | D3DDDIRS_STENCILENABLE
        | D3DDDIRS_STENCILFAIL
        | D3DDDIRS_STENCILZFAIL
        | D3DDDIRS_STENCILPASS
        | D3DDDIRS_STENCILFUNC
        | D3DDDIRS_STENCILMASK
        | D3DDDIRS_STENCILWRITEMASK
        | D3DDDIRS_TWOSIDEDSTENCILMODE
        | D3DDDIRS_CCW_STENCILFAIL
        | D3DDDIRS_CCW_STENCILZFAIL
        | D3DDDIRS_CCW_STENCILPASS
        | D3DDDIRS_CCW_STENCILFUNC => dev.dsa_dirty = true,
        D3DDDIRS_STENCILREF => dev.stencil_ref_dirty = true,
        _ => {}
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_texture_stage_state(
    h_device: HANDLE,
    args: *const D3DDDIARG_TEXTURESTAGESTATE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let stage = a.Stage as usize;
    if stage >= 16 {
        return S_OK;
    }
    let st = &mut dev.tex_stages[stage];
    match a.State {
        D3DDDITSS_COLOROP => st.color_op = a.Value,
        D3DDDITSS_COLORARG1 => st.color_arg1 = a.Value,
        D3DDDITSS_COLORARG2 => st.color_arg2 = a.Value,
        D3DDDITSS_ALPHAOP => st.alpha_op = a.Value,
        D3DDDITSS_ALPHAARG1 => st.alpha_arg1 = a.Value,
        D3DDDITSS_ALPHAARG2 => st.alpha_arg2 = a.Value,
        D3DDDITSS_TEXCOORDINDEX => st.texcoord_index = a.Value,
        D3DDDITSS_ADDRESSU => {
            st.address_u = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_ADDRESSV => {
            st.address_v = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_ADDRESSW => {
            st.address_w = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_BORDERCOLOR => {
            st.border_color = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MAGFILTER => {
            st.mag_filter = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MINFILTER => {
            st.min_filter = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MIPFILTER => {
            st.mip_filter = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MIPMAPLODBIAS => {
            st.mip_lod_bias = f32::from_bits(a.Value);
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MAXMIPLEVEL => {
            st.max_mip_level = a.Value;
            dev.samplers_dirty = true;
        }
        D3DDDITSS_MAXANISOTROPY => {
            st.max_anisotropy = a.Value;
            dev.samplers_dirty = true;
        }
        _ => {}
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_texture(
    h_device: HANDLE,
    stage: UINT,
    h_texture: HANDLE,
) -> HRESULT {
    if h_device.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    if (stage as usize) < 16 {
        dev.textures[stage as usize] = h_texture as *mut D3d9Resource;
        dev.samplers_dirty = true;
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_transform(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETTRANSFORM,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    match a.TransformType {
        D3DTS_WORLD => dev.world = a.Matrix,
        D3DTS_VIEW => dev.view = a.Matrix,
        D3DTS_PROJECTION => dev.proj = a.Matrix,
        _ => {}
    }
    S_OK
}

unsafe extern "system" fn d3d9_multiply_transform(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETTRANSFORM,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    match a.TransformType {
        D3DTS_WORLD => dev.world = mat4_mul(&dev.world, &a.Matrix),
        D3DTS_VIEW => dev.view = mat4_mul(&dev.view, &a.Matrix),
        D3DTS_PROJECTION => dev.proj = mat4_mul(&dev.proj, &a.Matrix),
        _ => {}
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_stream_source(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETSTREAMSOURCE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let idx = a.Stream as usize;
    if idx < 16 {
        dev.streams[idx].res_ptr = a.hVertexBuffer as *mut D3d9Resource;
        dev.streams[idx].um_ptr = core::ptr::null();
        dev.streams[idx].offset = a.Offset;
        dev.streams[idx].stride = a.Stride;
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_stream_source_um(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETSTREAMSOURCEUM,
    p_um_buf: *const c_void,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let idx = a.Stream as usize;
    if idx < 16 {
        dev.streams[idx].res_ptr = core::ptr::null_mut();
        dev.streams[idx].um_ptr = p_um_buf;
        dev.streams[idx].offset = 0;
        dev.streams[idx].stride = a.Stride;
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_stream_source_freq(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETSTREAMSOURCEFREQ,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let idx = a.Stream as usize;
    if idx < 16 {
        dev.streams[idx].freq = a.Divider;
    }
    S_OK
}

unsafe extern "system" fn d3d9_set_indices(
    h_device: HANDLE,
    args: *const D3DDDIARG_SETINDICES,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    dev.ib_res = a.hIndexBuffer as *mut D3d9Resource;
    dev.ib_um_ptr = core::ptr::null();
    dev.ib_stride = a.Stride;
    S_OK
}

unsafe extern "system" fn d3d9_set_indices_um(
    h_device: HANDLE,
    index_size: UINT,
    p_um_buf: *const c_void,
) -> HRESULT {
    if h_device.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    dev.ib_res = core::ptr::null_mut();
    dev.ib_um_ptr = p_um_buf;
    dev.ib_stride = index_size;
    S_OK
}

unsafe extern "system" fn d3d9_draw_primitive(
    h_device: HANDLE,
    args: *const D3DDDIARG_DRAWPRIMITIVE,
    _p_flag_buffer: *const UINT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    dev.execute_draw(
        a.PrimitiveType,
        a.PrimitiveCount,
        false,
        a.VStart,
        0,
        0,
        0,
        0,
        None,
    );
    S_OK
}

unsafe extern "system" fn d3d9_draw_primitive2(
    h_device: HANDLE,
    args: *const D3DDDIARG_DRAWPRIMITIVE2,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    dev.execute_draw(
        a.PrimitiveType,
        a.PrimitiveCount,
        false,
        0,
        0,
        0,
        0,
        a.FirstVertexOffset,
        None,
    );
    S_OK
}

unsafe extern "system" fn d3d9_draw_indexed_primitive(
    h_device: HANDLE,
    args: *const D3DDDIARG_DRAWINDEXEDPRIMITIVE,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    dev.execute_draw(
        a.PrimitiveType,
        a.PrimitiveCount,
        true,
        a.StartIndex,
        a.BaseVertexIndex,
        a.MinIndex,
        a.NumVertices,
        0,
        None,
    );
    S_OK
}

unsafe extern "system" fn d3d9_draw_indexed_primitive2(
    h_device: HANDLE,
    args: *const D3DDDIARG_DRAWINDEXEDPRIMITIVE2,
    index_size: UINT,
    p_indices: *const c_void,
    _p_flag_buffer: *const UINT,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return E_INVALIDARG;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let stride0 = dev.streams[0].stride.max(1) as i32;
    let base_vtx = a.BaseVertexOffset / stride0;
    let um_ptr = if !p_indices.is_null() {
        Some(((p_indices as *const u8).add(a.StartIndexOffset as usize) as *const c_void, index_size))
    } else {
        None
    };
    let start_idx = if um_ptr.is_some() {
        0
    } else {
        a.StartIndexOffset / index_size.max(2)
    };
    dev.execute_draw(
        a.PrimitiveType,
        a.PrimitiveCount,
        true,
        start_idx,
        base_vtx,
        a.MinIndex,
        a.NumVertices,
        0,
        um_ptr,
    );
    S_OK
}

// ============================================================================
// Queries, StateBlocks, Misc Helpers
// ============================================================================

unsafe extern "system" fn d3d9_create_query(
    _h_device: HANDLE,
    args: *mut D3DDDIARG_CREATEQUERY,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let a = &mut *args;
    let q = Box::new(D3d9Query {
        query_type: a.QueryType,
        signaled: false,
    });
    a.hQuery = Box::into_raw(q) as HANDLE;
    S_OK
}

unsafe extern "system" fn d3d9_destroy_query(_h_device: HANDLE, h_query: HANDLE) -> HRESULT {
    if !h_query.is_null() {
        drop(Box::from_raw(h_query as *mut D3d9Query));
    }
    S_OK
}

unsafe extern "system" fn d3d9_issue_query(
    h_device: HANDLE,
    args: *const D3DDDIARG_ISSUEQUERY,
) -> HRESULT {
    if h_device.is_null() || args.is_null() || (*args).hQuery.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &*args;
    let q = &mut *(a.hQuery as *mut D3d9Query);
    if (a.Flags & 2) != 0 {
        // D3DISSUE_END
        if q.query_type == D3DDDIQUERYTYPE_EVENT {
            dev.flush_virgl(false);
        }
        q.signaled = true;
    }
    S_OK
}

unsafe extern "system" fn d3d9_get_query_data(
    h_device: HANDLE,
    args: *const D3DDDIARG_GETQUERYDATA,
) -> HRESULT {
    if args.is_null() || (*args).hQuery.is_null() || (*args).pData.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let q = &*(a.hQuery as *const D3d9Query);
    match q.query_type {
        D3DDDIQUERYTYPE_EVENT => {
            if !h_device.is_null() {
                let dev = &mut *(h_device as *mut D3d9Device);
                dev.flush_virgl(true);
            }
            *(a.pData as *mut BOOL) = 1;
            S_OK
        }
        D3DDDIQUERYTYPE_OCCLUSION => {
            *(a.pData as *mut UINT) = 1;
            S_OK
        }
        D3DDDIQUERYTYPE_TIMESTAMP => {
            *(a.pData as *mut u64) = 1;
            S_OK
        }
        D3DDDIQUERYTYPE_TIMESTAMPDISJOINT => {
            *(a.pData as *mut BOOL) = 0;
            S_OK
        }
        D3DDDIQUERYTYPE_TIMESTAMPFREQ => {
            *(a.pData as *mut u64) = 1_000_000_000;
            S_OK
        }
        _ => S_OK,
    }
}

unsafe extern "system" fn d3d9_state_set(
    h_device: HANDLE,
    args: *mut D3DDDIARG_STATESET,
) -> HRESULT {
    if h_device.is_null() || args.is_null() {
        return S_OK;
    }
    let dev = &mut *(h_device as *mut D3d9Device);
    let a = &mut *args;
    let snapshot = || D3d9StateSnapshot {
        render_states: dev.render_states.clone(),
        tex_stages: dev.tex_stages,
        textures: dev.textures,
        viewport: dev.viewport,
        z_range: dev.z_range,
        scissor: dev.scissor,
        world: dev.world,
        view: dev.view,
        proj: dev.proj,
        vs: dev.vs,
        ps: dev.ps,
        vdecl: dev.vdecl,
        streams: dev.streams,
        ib_res: dev.ib_res,
        ib_stride: dev.ib_stride,
    };
    match a.Operation {
        0 => {
            // D3DHAL_STATESETBEGIN
            let id = dev.next_stateblock_id;
            dev.next_stateblock_id = dev.next_stateblock_id.wrapping_add(1).max(1);
            dev.recording_stateblock = Some(id);
            a.hStateSet = id as usize as HANDLE;
        }
        1 => {
            // D3DHAL_STATESETEND
            if let Some(id) = dev.recording_stateblock.take() {
                dev.stateblocks.insert(id, snapshot());
                a.hStateSet = id as usize as HANDLE;
            }
        }
        2 => {
            // D3DHAL_STATESETDELETE
            let id = a.hStateSet as usize as u32;
            dev.stateblocks.remove(&id);
        }
        3 => {
            // D3DHAL_STATESETEXECUTE
            let id = a.hStateSet as usize as u32;
            if let Some(snap) = dev.stateblocks.get(&id).cloned() {
                dev.render_states = snap.render_states;
                dev.tex_stages = snap.tex_stages;
                dev.textures = snap.textures;
                dev.viewport = snap.viewport;
                dev.z_range = snap.z_range;
                dev.scissor = snap.scissor;
                dev.world = snap.world;
                dev.view = snap.view;
                dev.proj = snap.proj;
                dev.vs = snap.vs;
                dev.ps = snap.ps;
                dev.vdecl = snap.vdecl;
                dev.streams = snap.streams;
                dev.ib_res = snap.ib_res;
                dev.ib_stride = snap.ib_stride;
                dev.blend_dirty = true;
                dev.raster_dirty = true;
                dev.dsa_dirty = true;
                dev.stencil_ref_dirty = true;
                dev.blend_factor_dirty = true;
                dev.samplers_dirty = true;
                dev.vp_dirty = true;
                dev.scissor_dirty = true;
                dev.vs_const_dirty = true;
                dev.ps_const_dirty = true;
            }
        }
        4 => {
            // D3DHAL_STATESETCAPTURE
            let id = a.hStateSet as usize as u32;
            dev.stateblocks.insert(id, snapshot());
        }
        5 => {
            // D3DHAL_STATESETCREATE
            let id = dev.next_stateblock_id;
            dev.next_stateblock_id = dev.next_stateblock_id.wrapping_add(1).max(1);
            dev.stateblocks.insert(id, snapshot());
            a.hStateSet = id as usize as HANDLE;
        }
        _ => {}
    }
    S_OK
}

unsafe extern "system" fn d3d9_validate_device(
    _h_device: HANDLE,
    args: *mut D3DDDIARG_VALIDATETEXTURESTAGESTATE,
) -> HRESULT {
    if !args.is_null() {
        (*args).NumPasses = 1;
    }
    S_OK
}

unsafe extern "system" fn d3d9_get_info(
    _h_device: HANDLE,
    dev_info_id: UINT,
    p_dev_info: PVOID,
    dev_info_size: UINT,
) -> HRESULT {
    if dev_info_id == 4 && !p_dev_info.is_null() && (dev_info_size as usize) >= 16 {
        let out = core::slice::from_raw_parts_mut(p_dev_info as *mut u32, 4);
        out[0] = u32::from_le_bytes(*b"CACH");
        out[1] = 1;
        out[2] = 32;
        out[3] = 20;
        return S_OK;
    }
    E_NOTIMPL
}

unsafe extern "system" fn d3d9_set_display_mode(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_SETDISPLAYMODE,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_set_priority(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_SETPRIORITY,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_set_clip_plane(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_SETCLIPPLANE,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_generate_mip_sublevels(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_GENERATEMIPSUBLEVELS,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_query_resource_residency(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_QUERYRESOURCERESIDENCY,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_resolve_shared_resource(
    h_device: HANDLE,
    _args: *const D3DDDIARG_RESOLVESHAREDRESOURCE,
) -> HRESULT {
    if !h_device.is_null() {
        let dev = &mut *(h_device as *mut D3d9Device);
        dev.flush_virgl(true);
    }
    S_OK
}

unsafe extern "system" fn d3d9_discard(
    _h_device: HANDLE,
    _args: *const D3DDDIARG_DISCARD,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_check_direct_flip_support(
    _h_device: HANDLE,
    args: *mut D3DDDIARG_CHECKDIRECTFLIPSUPPORT,
) -> HRESULT {
    if !args.is_null() {
        (*args).Supported = 0;
    }
    S_OK
}

unsafe extern "system" fn d3d9_noop_2(_h: HANDLE, _a: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_noop_3(_h: HANDLE, _a: PVOID, _b: PVOID) -> HRESULT {
    S_OK
}

unsafe extern "system" fn d3d9_noop_4_f32(
    _h: HANDLE,
    _a: PVOID,
    _b: PVOID,
    _c: *const f32,
) -> HRESULT {
    S_OK
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3dcaps9_meets_wpf_tier2_requirements() {
        let caps = build_d3dcaps9();
        assert_eq!(caps.DeviceType, D3DDEVTYPE_HAL);
        assert!(caps.VertexShaderVersion >= 0xFFFE_0200);
        assert!(caps.PixelShaderVersion >= 0xFFFF_0200);
        assert!(caps.MaxSimultaneousTextures >= 4);
        assert!(caps.MaxTextureWidth >= 4096);
        assert!(caps.MaxTextureHeight >= 4096);
        // D3DCAPS2_CANSHARERESOURCE & D3DDEVCAPS2_CAN_STRETCHRECT_FROM_TEXTURES
        assert_ne!(caps.Caps2 & 0x8000_0000, 0);
        assert_ne!(caps.DevCaps2 & 0x0000_0010, 0);
        assert!(D3D9_FORMAT_TABLE.iter().any(|f| f.Format == D3DDDIFMT_A8R8G8B8));
        assert!(D3D9_FORMAT_TABLE.iter().any(|f| f.Format == D3DDDIFMT_X8R8G8B8));
        assert!(D3D9_FORMAT_TABLE.iter().any(|f| f.Format == D3DDDIFMT_D24S8));
        assert!(D3D9_FORMAT_TABLE.iter().any(|f| f.Format == D3DDDIFMT_A8));
    }

    #[test]
    fn d3d9_decl_and_format_mappings_match_endianness() {
        // D3DCOLOR is 0xAARRGGBB = [B, G, R, A] in LE memory
        assert_eq!(
            d3d9_decl_type_to_pipe(D3DDECLTYPE_D3DCOLOR),
            PipeFormat::B8G8R8A8Unorm
        );
        let a8 = d3d9_format_info(D3DDDIFMT_A8);
        assert_eq!(a8.pipe_format, PipeFormat::R8Unorm);
        assert_eq!(a8.swizzle, [4, 4, 4, 0]);
        assert_eq!(a8.bytes_per_block, 1);
    }
}
