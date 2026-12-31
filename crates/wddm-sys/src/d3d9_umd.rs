//! WDDM 1.2 (`0x3004`, Win8+) Direct3D 9 User-Mode Display Driver (UMD) FFI bindings.
//!
//! Structure sizes, field offsets, and function table layouts are verified at compile time
//! on both `x86_64` and `x86` against Microsoft WDK 10.0.26100 (`d3dumddi.h`, `d3dukmdt.h`,
//! and `d3d9caps.h`) with `D3D_UMD_INTERFACE_VERSION = D3D_UMD_INTERFACE_VERSION_WIN8 (0x3004)`.

use core::ffi::c_void;
use core::mem::{offset_of, size_of};

use crate::nt::*;
use crate::umd::{
    D3DDDI_ADAPTERCALLBACKS, D3DDDI_DEVICECALLBACKS, D3DDDI_MAX_BROADCAST_CONTEXT,
    D3DDDI_OPENALLOCATIONINFO, D3DKMT_HANDLE,
};

pub const D3D_UMD_INTERFACE_VERSION_VISTA: u32 = 0x000C;
pub const D3D_UMD_INTERFACE_VERSION_WIN7: u32 = 0x2003;
pub const D3D_UMD_INTERFACE_VERSION_WIN8: u32 = 0x3004;
pub const D3D_UMD_INTERFACE_VERSION_WDDM1_3: u32 = 0x4002;
pub const D3D_UMD_INTERFACE_VERSION_WDDM2_0: u32 = 0x5002;

// Common `D3DDDIFORMAT` values (`d3dukmdt.h` / `d3d9types.h`)
pub const D3DDDIFMT_UNKNOWN: u32 = 0;
pub const D3DDDIFMT_R8G8B8: u32 = 20;
pub const D3DDDIFMT_A8R8G8B8: u32 = 21;
pub const D3DDDIFMT_X8R8G8B8: u32 = 22;
pub const D3DDDIFMT_R5G6B5: u32 = 23;
pub const D3DDDIFMT_X1R5G5B5: u32 = 24;
pub const D3DDDIFMT_A1R5G5B5: u32 = 25;
pub const D3DDDIFMT_A4R4G4B4: u32 = 26;
pub const D3DDDIFMT_A8: u32 = 28;
pub const D3DDDIFMT_A2B10G10R10: u32 = 31;
pub const D3DDDIFMT_A8B8G8R8: u32 = 32;
pub const D3DDDIFMT_X8B8G8R8: u32 = 33;
pub const D3DDDIFMT_G16R16: u32 = 34;
pub const D3DDDIFMT_A2R10G10B10: u32 = 35;
pub const D3DDDIFMT_A16B16G16R16: u32 = 36;
pub const D3DDDIFMT_L8: u32 = 50;
pub const D3DDDIFMT_A8L8: u32 = 51;
pub const D3DDDIFMT_L16: u32 = 81;
pub const D3DDDIFMT_D16_LOCKABLE: u32 = 70;
pub const D3DDDIFMT_D32: u32 = 71;
pub const D3DDDIFMT_D24S8: u32 = 75;
pub const D3DDDIFMT_D24X8: u32 = 77;
pub const D3DDDIFMT_D16: u32 = 80;
pub const D3DDDIFMT_VERTEXDATA: u32 = 100;
pub const D3DDDIFMT_INDEX16: u32 = 101;
pub const D3DDDIFMT_INDEX32: u32 = 102;
pub const D3DDDIFMT_R16F: u32 = 111;
pub const D3DDDIFMT_G16R16F: u32 = 112;
pub const D3DDDIFMT_A16B16G16R16F: u32 = 113;
pub const D3DDDIFMT_R32F: u32 = 114;
pub const D3DDDIFMT_G32R32F: u32 = 115;
pub const D3DDDIFMT_A32B32G32R32F: u32 = 116;
pub const D3DDDIFMT_DXT1: u32 = u32::from_le_bytes(*b"DXT1");
pub const D3DDDIFMT_DXT2: u32 = u32::from_le_bytes(*b"DXT2");
pub const D3DDDIFMT_DXT3: u32 = u32::from_le_bytes(*b"DXT3");
pub const D3DDDIFMT_DXT4: u32 = u32::from_le_bytes(*b"DXT4");
pub const D3DDDIFMT_DXT5: u32 = u32::from_le_bytes(*b"DXT5");
pub const D3DDDIFMT_INTZ: u32 = u32::from_le_bytes(*b"INTZ");
pub const D3DDDIFMT_NULL: u32 = u32::from_le_bytes(*b"NULL");

// `D3DDDI_POOL` values
pub const D3DDDIPOOL_SYSTEMMEM: u32 = 1;
pub const D3DDDIPOOL_VIDEOMEMORY: u32 = 2;
pub const D3DDDIPOOL_LOCALVIDMEM: u32 = 3;
pub const D3DDDIPOOL_NONLOCALVIDMEM: u32 = 4;

// `D3DDDICAPS_TYPE` values
pub const D3DDDICAPS_DDRAW: u32 = 1;
pub const D3DDDICAPS_DDRAW_MODE_SPECIFIC: u32 = 2;
pub const D3DDDICAPS_GETFORMATCOUNT: u32 = 3;
pub const D3DDDICAPS_GETFORMATDATA: u32 = 4;
pub const D3DDDICAPS_GETMULTISAMPLEQUALITYLEVELS: u32 = 5;
pub const D3DDDICAPS_GETD3DQUERYCOUNT: u32 = 6;
pub const D3DDDICAPS_GETD3DQUERYDATA: u32 = 7;
pub const D3DDDICAPS_GETD3D9CAPS: u32 = 13;
pub const D3DDDICAPS_GETDECODEGUIDCOUNT: u32 = 14;
pub const D3DDDICAPS_GETVIDEOPROCESSORDEVICEGUIDCOUNT: u32 = 22;
pub const D3DDDICAPS_GETEXTENSIONGUIDCOUNT: u32 = 31;
pub const D3DDDICAPS_GETGAMMARAMPCAPS: u32 = 34;
pub const D3DDDICAPS_CHECKOVERLAYSUPPORT: u32 = 35;
pub const D3DDDICAPS_GET_ARCHITECTURE_INFO: u32 = 45;
pub const D3DDDICAPS_GET_SHADER_MIN_PRECISION_SUPPORT: u32 = 46;
pub const D3DDDICAPS_GET_MULTIPLANE_OVERLAY_CAPS: u32 = 47;
pub const D3DDDICAPS_GET_SIMPLE_INSTANCING_SUPPORT: u32 = 50;
pub const D3DDDICAPS_GET_MARKER_CAPS: u32 = 51;

// `FORMATOP_*` flags
pub const FORMATOP_TEXTURE: u32 = 0x0000_0001;
pub const FORMATOP_VOLUMETEXTURE: u32 = 0x0000_0002;
pub const FORMATOP_CUBETEXTURE: u32 = 0x0000_0004;
pub const FORMATOP_OFFSCREEN_RENDERTARGET: u32 = 0x0000_0008;
pub const FORMATOP_SAME_FORMAT_RENDERTARGET: u32 = 0x0000_0010;
pub const FORMATOP_ZSTENCIL: u32 = 0x0000_0040;
pub const FORMATOP_ZSTENCIL_WITH_ARBITRARY_COLOR_DEPTH: u32 = 0x0000_0080;
pub const FORMATOP_SAME_FORMAT_UP_TO_ALPHA_RENDERTARGET: u32 = 0x0000_0100;
pub const FORMATOP_DISPLAYMODE: u32 = 0x0000_0400;
pub const FORMATOP_3DACCELERATION: u32 = 0x0000_0800;
pub const FORMATOP_PIXELSIZE: u32 = 0x0000_1000;
pub const FORMATOP_CONVERT_TO_ARGB: u32 = 0x0000_2000;
pub const FORMATOP_OFFSCREENPLAIN: u32 = 0x0000_4000;
pub const FORMATOP_SRGBREAD: u32 = 0x0000_8000;
pub const FORMATOP_BUMPMAP: u32 = 0x0001_0000;
pub const FORMATOP_NOFILTER: u32 = 0x0004_0000;
pub const FORMATOP_MEMBEROFGROUP_ARGB: u32 = 0x0008_0000;
pub const FORMATOP_SRGBWRITE: u32 = 0x0010_0000;
pub const FORMATOP_AUTOGENMIPMAP: u32 = 0x0040_0000;
pub const FORMATOP_VERTEXTEXTURE: u32 = 0x0080_0000;

// `D3DDDI_RESOURCEFLAGS` bits
pub const D3DDDI_RF_RENDERTARGET: u32 = 0x0000_0001;
pub const D3DDDI_RF_ZBUFFER: u32 = 0x0000_0002;
pub const D3DDDI_RF_DYNAMIC: u32 = 0x0000_0004;
pub const D3DDDI_RF_AUTOGENMIPMAP: u32 = 0x0000_0010;
pub const D3DDDI_RF_SHAREDRESOURCE: u32 = 0x0000_0800;
pub const D3DDDI_RF_PRIMARY: u32 = 0x0000_8000;
pub const D3DDDI_RF_TEXTURE: u32 = 0x0001_0000;
pub const D3DDDI_RF_CUBEMAP: u32 = 0x0002_0000;
pub const D3DDDI_RF_VOLUME: u32 = 0x0004_0000;
pub const D3DDDI_RF_VERTEXBUFFER: u32 = 0x0008_0000;
pub const D3DDDI_RF_INDEXBUFFER: u32 = 0x0010_0000;

// `D3DDDI_LOCKFLAGS` bits
pub const D3DDDI_LOCK_READONLY: u32 = 0x0000_0001;
pub const D3DDDI_LOCK_WRITEONLY: u32 = 0x0000_0002;
pub const D3DDDI_LOCK_NOOVERWRITE: u32 = 0x0000_0004;
pub const D3DDDI_LOCK_DISCARD: u32 = 0x0000_0008;
pub const D3DDDI_LOCK_RANGEVALID: u32 = 0x0000_0010;
pub const D3DDDI_LOCK_AREAVALID: u32 = 0x0000_0020;
pub const D3DDDI_LOCK_BOXVALID: u32 = 0x0000_0040;
pub const D3DDDI_LOCK_NOTIFYONLY: u32 = 0x0000_0080;

// `D3DDDI_LOCKASYNCFLAGS` bits
pub const D3DDDI_LOCKASYNC_NOOVERWRITE: u32 = 0x0000_0001;
pub const D3DDDI_LOCKASYNC_DISCARD: u32 = 0x0000_0002;
pub const D3DDDI_LOCKASYNC_RANGEVALID: u32 = 0x0000_0004;
pub const D3DDDI_LOCKASYNC_AREAVALID: u32 = 0x0000_0008;
pub const D3DDDI_LOCKASYNC_BOXVALID: u32 = 0x0000_0010;
pub const D3DDDI_LOCKASYNC_NOTIFYONLY: u32 = 0x0000_0040;

// `D3DCLEAR_*` flags
pub const D3DCLEAR_TARGET: u32 = 0x0000_0001;
pub const D3DCLEAR_ZBUFFER: u32 = 0x0000_0002;
pub const D3DCLEAR_STENCIL: u32 = 0x0000_0004;

// `D3DPRIMITIVETYPE`
pub const D3DPT_POINTLIST: u32 = 1;
pub const D3DPT_LINELIST: u32 = 2;
pub const D3DPT_LINESTRIP: u32 = 3;
pub const D3DPT_TRIANGLELIST: u32 = 4;
pub const D3DPT_TRIANGLESTRIP: u32 = 5;
pub const D3DPT_TRIANGLEFAN: u32 = 6;

// `D3DDDIQUERYTYPE`
pub const D3DDDIQUERYTYPE_VCACHE: u32 = 4;
pub const D3DDDIQUERYTYPE_EVENT: u32 = 8;
pub const D3DDDIQUERYTYPE_OCCLUSION: u32 = 9;
pub const D3DDDIQUERYTYPE_TIMESTAMP: u32 = 10;
pub const D3DDDIQUERYTYPE_TIMESTAMPDISJOINT: u32 = 11;
pub const D3DDDIQUERYTYPE_TIMESTAMPFREQ: u32 = 12;

// `D3DDDIRENDERSTATETYPE`
pub const D3DDDIRS_ZENABLE: u32 = 7;
pub const D3DDDIRS_FILLMODE: u32 = 8;
pub const D3DDDIRS_SHADEMODE: u32 = 9;
pub const D3DDDIRS_ZWRITEENABLE: u32 = 14;
pub const D3DDDIRS_ALPHATESTENABLE: u32 = 15;
pub const D3DDDIRS_SRCBLEND: u32 = 19;
pub const D3DDDIRS_DESTBLEND: u32 = 20;
pub const D3DDDIRS_CULLMODE: u32 = 22;
pub const D3DDDIRS_ZFUNC: u32 = 23;
pub const D3DDDIRS_ALPHAREF: u32 = 24;
pub const D3DDDIRS_ALPHAFUNC: u32 = 25;
pub const D3DDDIRS_ALPHABLENDENABLE: u32 = 27;
pub const D3DDDIRS_FOGENABLE: u32 = 28;
pub const D3DDDIRS_SPECULARENABLE: u32 = 29;
pub const D3DDDIRS_STENCILENABLE: u32 = 52;
pub const D3DDDIRS_STENCILFAIL: u32 = 53;
pub const D3DDDIRS_STENCILZFAIL: u32 = 54;
pub const D3DDDIRS_STENCILPASS: u32 = 55;
pub const D3DDDIRS_STENCILFUNC: u32 = 56;
pub const D3DDDIRS_STENCILREF: u32 = 57;
pub const D3DDDIRS_STENCILMASK: u32 = 58;
pub const D3DDDIRS_STENCILWRITEMASK: u32 = 59;
pub const D3DDDIRS_TEXTUREFACTOR: u32 = 60;
pub const D3DDDIRS_LIGHTING: u32 = 137;
pub const D3DDDIRS_COLORWRITEENABLE: u32 = 168;
pub const D3DDDIRS_BLENDOP: u32 = 171;
pub const D3DDDIRS_SCISSORTESTENABLE: u32 = 174;
pub const D3DDDIRS_SLOPESCALEDEPTHBIAS: u32 = 175;
pub const D3DDDIRS_TWOSIDEDSTENCILMODE: u32 = 185;
pub const D3DDDIRS_CCW_STENCILFAIL: u32 = 186;
pub const D3DDDIRS_CCW_STENCILZFAIL: u32 = 187;
pub const D3DDDIRS_CCW_STENCILPASS: u32 = 188;
pub const D3DDDIRS_CCW_STENCILFUNC: u32 = 189;
pub const D3DDDIRS_COLORWRITEENABLE1: u32 = 190;
pub const D3DDDIRS_COLORWRITEENABLE2: u32 = 191;
pub const D3DDDIRS_COLORWRITEENABLE3: u32 = 192;
pub const D3DDDIRS_BLENDFACTOR: u32 = 193;
pub const D3DDDIRS_SRGBWRITEENABLE: u32 = 194;
pub const D3DDDIRS_DEPTHBIAS: u32 = 195;
pub const D3DDDIRS_SEPARATEALPHABLENDENABLE: u32 = 206;
pub const D3DDDIRS_SRCBLENDALPHA: u32 = 207;
pub const D3DDDIRS_DESTBLENDALPHA: u32 = 208;
pub const D3DDDIRS_BLENDOPALPHA: u32 = 209;

// `D3DDDITEXTURESTAGESTATETYPE`
pub const D3DDDITSS_COLOROP: u32 = 1;
pub const D3DDDITSS_COLORARG1: u32 = 2;
pub const D3DDDITSS_COLORARG2: u32 = 3;
pub const D3DDDITSS_ALPHAOP: u32 = 4;
pub const D3DDDITSS_ALPHAARG1: u32 = 5;
pub const D3DDDITSS_ALPHAARG2: u32 = 6;
pub const D3DDDITSS_TEXCOORDINDEX: u32 = 11;
pub const D3DDDITSS_ADDRESSU: u32 = 13;
pub const D3DDDITSS_ADDRESSV: u32 = 14;
pub const D3DDDITSS_BORDERCOLOR: u32 = 15;
pub const D3DDDITSS_MAGFILTER: u32 = 16;
pub const D3DDDITSS_MINFILTER: u32 = 17;
pub const D3DDDITSS_MIPFILTER: u32 = 18;
pub const D3DDDITSS_MIPMAPLODBIAS: u32 = 19;
pub const D3DDDITSS_MAXMIPLEVEL: u32 = 20;
pub const D3DDDITSS_MAXANISOTROPY: u32 = 21;
pub const D3DDDITSS_TEXTURETRANSFORMFLAGS: u32 = 24;
pub const D3DDDITSS_ADDRESSW: u32 = 25;
pub const D3DDDITSS_COLORARG0: u32 = 26;
pub const D3DDDITSS_ALPHAARG0: u32 = 27;
pub const D3DDDITSS_RESULTARG: u32 = 28;
pub const D3DDDITSS_SRGBTEXTURE: u32 = 29;
pub const D3DDDITSS_CONSTANT: u32 = 32;

// `D3DDECLTYPE`
pub const D3DDECLTYPE_FLOAT1: u8 = 0;
pub const D3DDECLTYPE_FLOAT2: u8 = 1;
pub const D3DDECLTYPE_FLOAT3: u8 = 2;
pub const D3DDECLTYPE_FLOAT4: u8 = 3;
pub const D3DDECLTYPE_D3DCOLOR: u8 = 4;
pub const D3DDECLTYPE_UBYTE4: u8 = 5;
pub const D3DDECLTYPE_SHORT2: u8 = 6;
pub const D3DDECLTYPE_SHORT4: u8 = 7;
pub const D3DDECLTYPE_UBYTE4N: u8 = 8;
pub const D3DDECLTYPE_SHORT2N: u8 = 9;
pub const D3DDECLTYPE_SHORT4N: u8 = 10;
pub const D3DDECLTYPE_USHORT2N: u8 = 11;
pub const D3DDECLTYPE_USHORT4N: u8 = 12;
pub const D3DDECLTYPE_UDEC3: u8 = 13;
pub const D3DDECLTYPE_DEC3N: u8 = 14;
pub const D3DDECLTYPE_FLOAT16_2: u8 = 15;
pub const D3DDECLTYPE_FLOAT16_4: u8 = 16;
pub const D3DDECLTYPE_UNUSED: u8 = 17;

// `D3DDECLUSAGE`
pub const D3DDECLUSAGE_POSITION: u8 = 0;
pub const D3DDECLUSAGE_BLENDWEIGHT: u8 = 1;
pub const D3DDECLUSAGE_BLENDINDICES: u8 = 2;
pub const D3DDECLUSAGE_NORMAL: u8 = 3;
pub const D3DDECLUSAGE_PSIZE: u8 = 4;
pub const D3DDECLUSAGE_TEXCOORD: u8 = 5;
pub const D3DDECLUSAGE_TANGENT: u8 = 6;
pub const D3DDECLUSAGE_BINORMAL: u8 = 7;
pub const D3DDECLUSAGE_TESSFACTOR: u8 = 8;
pub const D3DDECLUSAGE_POSITIONT: u8 = 9;
pub const D3DDECLUSAGE_COLOR: u8 = 10;
pub const D3DDECLUSAGE_FOG: u8 = 11;
pub const D3DDECLUSAGE_DEPTH: u8 = 12;
pub const D3DDECLUSAGE_SAMPLE: u8 = 13;

// `D3DTRANSFORMSTATETYPE`
pub const D3DTS_VIEW: u32 = 2;
pub const D3DTS_PROJECTION: u32 = 3;
pub const D3DTS_TEXTURE0: u32 = 16;
pub const D3DTS_WORLD: u32 = 256;

// `D3DERR_*` return codes
pub const D3DERR_NOTAVAILABLE: HRESULT = 0x8876_086A_u32 as i32;
pub const D3DERR_INVALIDCALL: HRESULT = 0x8876_086C_u32 as i32;
pub const D3DERR_OUTOFVIDEOMEMORY: HRESULT = 0x8876_017C_u32 as i32;
pub const D3DERR_WASSTILLDRAWING: HRESULT = 0x8876_021C_u32 as i32;

// `D3DCAPS9` helper constants
pub const D3DDEVTYPE_HAL: u32 = 1;
pub const D3DVS_VERSION_3_0: u32 = 0xFFFE_0300;
pub const D3DPS_VERSION_3_0: u32 = 0xFFFF_0300;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_RATIONAL {
    pub Numerator: UINT,
    pub Denominator: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIBOX {
    pub Left: UINT,
    pub Top: UINT,
    pub Right: UINT,
    pub Bottom: UINT,
    pub Front: UINT,
    pub Back: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIRANGE {
    pub Offset: UINT,
    pub Size: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_GETCAPS {
    pub Type: UINT,
    pub pInfo: PVOID,
    pub pData: PVOID,
    pub DataSize: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DDRAW_CAPS {
    pub Caps: UINT,
    pub Caps2: UINT,
    pub CKeyCaps: UINT,
    pub FxCaps: UINT,
    pub MaxVideoPorts: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DDRAW_MODE_SPECIFIC_CAPS {
    pub Head: UINT,
    pub Caps: UINT,
    pub CKeyCaps: UINT,
    pub FxCaps: UINT,
    pub MaxVisibleOverlays: UINT,
    pub MinOverlayStretch: UINT,
    pub MaxOverlayStretch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FORMATOP {
    pub Format: UINT,
    pub Operations: UINT,
    pub FlipMsTypes: UINT,
    pub BltMsTypes: UINT,
    pub PrivateFormatBitCount: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DDIMULTISAMPLEQUALITYLEVELSDATA {
    pub Format: UINT,
    pub Flip: BOOL,
    pub MsType: UINT,
    pub QualityLevels: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DVSHADERCAPS2_0 {
    pub Caps: u32,
    pub DynamicFlowControlDepth: i32,
    pub NumTemps: i32,
    pub StaticFlowControlDepth: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DPSHADERCAPS2_0 {
    pub Caps: u32,
    pub DynamicFlowControlDepth: i32,
    pub NumTemps: i32,
    pub StaticFlowControlDepth: i32,
    pub NumInstructionSlots: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DCAPS9 {
    pub DeviceType: u32,
    pub AdapterOrdinal: UINT,
    pub Caps: u32,
    pub Caps2: u32,
    pub Caps3: u32,
    pub PresentationIntervals: u32,
    pub CursorCaps: u32,
    pub DevCaps: u32,
    pub PrimitiveMiscCaps: u32,
    pub RasterCaps: u32,
    pub ZCmpCaps: u32,
    pub SrcBlendCaps: u32,
    pub DestBlendCaps: u32,
    pub AlphaCmpCaps: u32,
    pub ShadeCaps: u32,
    pub TextureCaps: u32,
    pub TextureFilterCaps: u32,
    pub CubeTextureFilterCaps: u32,
    pub VolumeTextureFilterCaps: u32,
    pub TextureAddressCaps: u32,
    pub VolumeTextureAddressCaps: u32,
    pub LineCaps: u32,
    pub MaxTextureWidth: u32,
    pub MaxTextureHeight: u32,
    pub MaxVolumeExtent: u32,
    pub MaxTextureRepeat: u32,
    pub MaxTextureAspectRatio: u32,
    pub MaxAnisotropy: u32,
    pub MaxVertexW: f32,
    pub GuardBandLeft: f32,
    pub GuardBandTop: f32,
    pub GuardBandRight: f32,
    pub GuardBandBottom: f32,
    pub ExtentsAdjust: f32,
    pub StencilCaps: u32,
    pub FVFCaps: u32,
    pub TextureOpCaps: u32,
    pub MaxTextureBlendStages: u32,
    pub MaxSimultaneousTextures: u32,
    pub VertexProcessingCaps: u32,
    pub MaxActiveLights: u32,
    pub MaxUserClipPlanes: u32,
    pub MaxVertexBlendMatrices: u32,
    pub MaxVertexBlendMatrixIndex: u32,
    pub MaxPointSize: f32,
    pub MaxPrimitiveCount: u32,
    pub MaxVertexIndex: u32,
    pub MaxStreams: u32,
    pub MaxStreamStride: u32,
    pub VertexShaderVersion: u32,
    pub MaxVertexShaderConst: u32,
    pub PixelShaderVersion: u32,
    pub PixelShader1xMaxValue: f32,
    pub DevCaps2: u32,
    pub MaxNpatchTessellationLevel: f32,
    pub Reserved5: u32,
    pub MasterAdapterOrdinal: UINT,
    pub AdapterOrdinalInGroup: UINT,
    pub NumberOfAdaptersInGroup: UINT,
    pub DeclTypes: u32,
    pub NumSimultaneousRTs: u32,
    pub StretchRectFilterCaps: u32,
    pub VS20Caps: D3DVSHADERCAPS2_0,
    pub PS20Caps: D3DPSHADERCAPS2_0,
    pub VertexTextureFilterCaps: u32,
    pub MaxVShaderInstructionsExecuted: u32,
    pub MaxPShaderInstructionsExecuted: u32,
    pub MaxVertexShader30InstructionSlots: u32,
    pub MaxPixelShader30InstructionSlots: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_ADAPTERFUNCS {
    pub pfnGetCaps: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_GETCAPS) -> HRESULT>,
    pub pfnCreateDevice:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATEDEVICE) -> HRESULT>,
    pub pfnCloseAdapter: Option<unsafe extern "system" fn(HANDLE) -> HRESULT>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_OPENADAPTER {
    pub hAdapter: HANDLE,
    pub Interface: UINT,
    pub Version: UINT,
    pub pAdapterCallbacks: *const D3DDDI_ADAPTERCALLBACKS,
    pub pAdapterFuncs: *mut D3DDDI_ADAPTERFUNCS,
    pub DriverVersion: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATEDEVICE {
    pub hDevice: HANDLE,
    pub Interface: UINT,
    pub Version: UINT,
    pub pCallbacks: *const D3DDDI_DEVICECALLBACKS,
    pub pCommandBuffer: PVOID,
    pub CommandBufferSize: UINT,
    pub pAllocationList: PVOID,
    pub AllocationListSize: UINT,
    pub pPatchLocationList: PVOID,
    pub PatchLocationListSize: UINT,
    pub pDeviceFuncs: *mut D3DDDI_DEVICEFUNCS,
    pub Flags: UINT,
    pub CommandBuffer: D3DGPU_VIRTUAL_ADDRESS,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_SURFACEINFO {
    pub Width: UINT,
    pub Height: UINT,
    pub Depth: UINT,
    pub pSysMem: *const c_void,
    pub SysMemPitch: UINT,
    pub SysMemSlicePitch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATERESOURCE {
    pub Format: UINT,
    pub Pool: UINT,
    pub MultisampleType: UINT,
    pub MultisampleQuality: UINT,
    pub pSurfList: *const D3DDDI_SURFACEINFO,
    pub SurfCount: UINT,
    pub MipLevels: UINT,
    pub Fvf: UINT,
    pub VidPnSourceId: UINT,
    pub RefreshRate: D3DDDI_RATIONAL,
    pub hResource: HANDLE,
    pub Flags: UINT,
    pub Rotation: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATERESOURCE2 {
    pub Format: UINT,
    pub Pool: UINT,
    pub MultisampleType: UINT,
    pub MultisampleQuality: UINT,
    pub pSurfList: *const D3DDDI_SURFACEINFO,
    pub SurfCount: UINT,
    pub MipLevels: UINT,
    pub Fvf: UINT,
    pub VidPnSourceId: UINT,
    pub RefreshRate: D3DDDI_RATIONAL,
    pub hResource: HANDLE,
    pub Flags: UINT,
    pub Rotation: UINT,
    pub Flags2: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_OPENRESOURCE {
    pub NumAllocations: UINT,
    pub pOpenAllocationInfo: *const D3DDDI_OPENALLOCATIONINFO,
    pub hKMResource: D3DKMT_HANDLE,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hResource: HANDLE,
    pub Rotation: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3DDDIARG_LOCK_REGION {
    pub Range: D3DDDIRANGE,
    pub Area: D3DDDI_RECT,
    pub Box: D3DDDIBOX,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDIARG_LOCK {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub Region: D3DDDIARG_LOCK_REGION,
    pub pSurfData: PVOID,
    pub Pitch: UINT,
    pub SlicePitch: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_UNLOCK {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDIARG_LOCKASYNC {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub Flags: UINT,
    pub Region: D3DDDIARG_LOCK_REGION,
    pub hCookie: HANDLE,
    pub pSurfData: PVOID,
    pub Pitch: UINT,
    pub SlicePitch: UINT,
    pub GpuVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_UNLOCKASYNC {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_RENAME {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub hCookie: HANDLE,
    pub GpuVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_PRESENT {
    pub hSrcResource: HANDLE,
    pub SrcSubResourceIndex: UINT,
    pub hDstResource: HANDLE,
    pub DstSubResourceIndex: UINT,
    pub Flags: UINT,
    pub FlipInterval: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_PRESENTSURFACE {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_PRESENT1 {
    pub phSrcResources: *const D3DDDIARG_PRESENTSURFACE,
    pub SrcResources: UINT,
    pub hDstResource: HANDLE,
    pub DstSubResourceIndex: UINT,
    pub Flags: UINT,
    pub FlipInterval: UINT,
    pub Reserved: UINT,
    pub pDirtyRects: *const D3DDDI_RECT,
    pub DirtyRects: UINT,
}

/// WDDM 1.2 (`0x3004`) `D3DDDICB_PRESENT` layout (536 bytes on x64, 272 bytes on x86).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDICB_PRESENT {
    pub hSrcAllocation: D3DKMT_HANDLE,
    pub hDstAllocation: D3DKMT_HANDLE,
    pub hContext: HANDLE,
    pub BroadcastContextCount: UINT,
    pub BroadcastContext: [HANDLE; D3DDDI_MAX_BROADCAST_CONTEXT],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_LOCK {
    pub hAllocation: D3DKMT_HANDLE,
    pub PrivateDriverData: UINT,
    pub NumPages: UINT,
    pub pPages: *const UINT,
    pub pData: PVOID,
    pub Flags: UINT,
    pub GpuVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_UNLOCK {
    pub NumAllocations: UINT,
    pub phAllocations: *const D3DKMT_HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_BLT {
    pub hSrcResource: HANDLE,
    pub SrcSubResourceIndex: UINT,
    pub SrcRect: D3DDDI_RECT,
    pub hDstResource: HANDLE,
    pub DstSubResourceIndex: UINT,
    pub DstRect: D3DDDI_RECT,
    pub ColorKey: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_TEXBLT {
    pub hDstResource: HANDLE,
    pub hSrcResource: HANDLE,
    pub CubeMapFace: UINT,
    pub DstPoint: D3DDDI_POINT,
    pub SrcRect: D3DDDI_RECT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_COLORFILL {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub DstRect: D3DDDI_RECT,
    pub Color: u32,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_DEPTHFILL {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub DstRect: D3DDDI_RECT,
    pub Depth: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_CLEAR {
    pub Flags: UINT,
    pub FillColor: UINT,
    pub FillDepth: f32,
    pub FillStencil: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETRENDERTARGET {
    pub RenderTargetIndex: UINT,
    pub hRenderTarget: HANDLE,
    pub SubResourceIndex: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETDEPTHSTENCIL {
    pub hZBuffer: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_VIEWPORTINFO {
    pub X: UINT,
    pub Y: UINT,
    pub Width: UINT,
    pub Height: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_ZRANGE {
    pub MinZ: f32,
    pub MaxZ: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_RENDERSTATE {
    pub State: UINT,
    pub Value: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_TEXTURESTAGESTATE {
    pub Stage: UINT,
    pub State: UINT,
    pub Value: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETSTREAMSOURCE {
    pub Stream: UINT,
    pub hVertexBuffer: HANDLE,
    pub Offset: UINT,
    pub Stride: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETSTREAMSOURCEUM {
    pub Stream: UINT,
    pub Stride: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETSTREAMSOURCEFREQ {
    pub Stream: UINT,
    pub Divider: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETINDICES {
    pub hIndexBuffer: HANDLE,
    pub Stride: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_DRAWPRIMITIVE {
    pub PrimitiveType: UINT,
    pub VStart: UINT,
    pub PrimitiveCount: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_DRAWPRIMITIVE2 {
    pub PrimitiveType: UINT,
    pub FirstVertexOffset: UINT,
    pub PrimitiveCount: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_DRAWINDEXEDPRIMITIVE {
    pub PrimitiveType: UINT,
    pub BaseVertexIndex: i32,
    pub MinIndex: UINT,
    pub NumVertices: UINT,
    pub StartIndex: UINT,
    pub PrimitiveCount: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_DRAWINDEXEDPRIMITIVE2 {
    pub PrimitiveType: UINT,
    pub BaseVertexOffset: i32,
    pub MinIndex: UINT,
    pub NumVertices: UINT,
    pub StartIndexOffset: UINT,
    pub PrimitiveCount: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATEVERTEXSHADERDECL {
    pub NumVertexElements: UINT,
    pub ShaderHandle: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATEVERTEXSHADERFUNC {
    pub Size: UINT,
    pub ShaderHandle: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATEPIXELSHADER {
    pub CodeSize: UINT,
    pub ShaderHandle: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETVERTEXSHADERCONST {
    pub Register: UINT,
    pub Count: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETPIXELSHADERCONST {
    pub Register: UINT,
    pub Count: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIVERTEXELEMENT {
    pub Stream: u16,
    pub Offset: u16,
    pub Type: u8,
    pub Method: u8,
    pub Usage: u8,
    pub UsageIndex: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CREATEQUERY {
    pub QueryType: UINT,
    pub hQuery: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_ISSUEQUERY {
    pub hQuery: HANDLE,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_GETQUERYDATA {
    pub hQuery: HANDLE,
    pub pData: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_VALIDATETEXTURESTAGESTATE {
    pub NumPasses: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETTRANSFORM {
    pub TransformType: UINT,
    pub Matrix: [f32; 16],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_UPDATESUBRESOURCEUP {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
    pub DstBox: D3DDDIBOX,
    pub pSysMemUP: *const c_void,
    pub RowPitch: UINT,
    pub DepthPitch: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_DISCARD {
    pub hResource: HANDLE,
    pub FirstSubResource: UINT,
    pub NumSubResources: UINT,
    pub pRects: *const D3DDDI_RECT,
    pub NumRects: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_CHECKDIRECTFLIPSUPPORT {
    pub hAppSwapchainResource: HANDLE,
    pub hDWMSwapchainResource: HANDLE,
    pub CheckDirectFlipFlags: UINT,
    pub Supported: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_STATESET {
    pub Operation: UINT,
    pub StateBlockType: UINT,
    pub hStateSet: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETDISPLAYMODE {
    pub hResource: HANDLE,
    pub SubResourceIndex: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_GENERATEMIPSUBLEVELS {
    pub hResource: HANDLE,
    pub Filter: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_QUERYRESOURCERESIDENCY {
    pub pHandleList: *const HANDLE,
    pub NumResources: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_RESOLVESHAREDRESOURCE {
    pub hResource: HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_VOLUMEBLT {
    pub hDstResource: HANDLE,
    pub hSrcResource: HANDLE,
    pub DstX: UINT,
    pub DstY: UINT,
    pub DstZ: UINT,
    pub SrcBox: D3DDDIBOX,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_BUFFERBLT {
    pub hDstResource: HANDLE,
    pub hSrcResource: HANDLE,
    pub Offset: UINT,
    pub SrcRange: D3DDDIRANGE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDIARG_SETPRIORITY {
    pub hResource: HANDLE,
    pub Priority: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_SETCLIPPLANE {
    pub Index: UINT,
    pub Plane: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDIARG_TRIMRESIDENCYSET {
    pub TrimFlags: UINT,
    pub NumBytesToTrim: u64,
}

/// Complete WDDM 1.2 / Win8 (`0x3004`) `D3DDDI_DEVICEFUNCS` table (131 function pointers).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDI_DEVICEFUNCS {
    pub pfnSetRenderState:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_RENDERSTATE) -> HRESULT>,
    pub pfnUpdateWInfo: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnValidateDevice:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_VALIDATETEXTURESTAGESTATE) -> HRESULT>,
    pub pfnSetTextureStageState:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_TEXTURESTAGESTATE) -> HRESULT>,
    pub pfnSetTexture: Option<unsafe extern "system" fn(HANDLE, UINT, HANDLE) -> HRESULT>,
    pub pfnSetPixelShader: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnSetPixelShaderConst: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETPIXELSHADERCONST, *const f32) -> HRESULT,
    >,
    pub pfnSetStreamSourceUm: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETSTREAMSOURCEUM, *const c_void) -> HRESULT,
    >,
    pub pfnSetIndices:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETINDICES) -> HRESULT>,
    pub pfnSetIndicesUm:
        Option<unsafe extern "system" fn(HANDLE, UINT, *const c_void) -> HRESULT>,
    pub pfnDrawPrimitive: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_DRAWPRIMITIVE, *const UINT) -> HRESULT,
    >,
    pub pfnDrawIndexedPrimitive:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_DRAWINDEXEDPRIMITIVE) -> HRESULT>,
    pub pfnDrawRectPatch: Option<unsafe extern "system" fn(HANDLE, PVOID, PVOID, *const f32) -> HRESULT>,
    pub pfnDrawTriPatch: Option<unsafe extern "system" fn(HANDLE, PVOID, PVOID, *const f32) -> HRESULT>,
    pub pfnDrawPrimitive2:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_DRAWPRIMITIVE2) -> HRESULT>,
    pub pfnDrawIndexedPrimitive2: Option<
        unsafe extern "system" fn(
            HANDLE,
            *const D3DDDIARG_DRAWINDEXEDPRIMITIVE2,
            UINT,
            *const c_void,
            *const UINT,
        ) -> HRESULT,
    >,
    pub pfnVolBlt: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_VOLUMEBLT) -> HRESULT>,
    pub pfnBufBlt: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_BUFFERBLT) -> HRESULT>,
    pub pfnTexBlt: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_TEXBLT) -> HRESULT>,
    pub pfnStateSet: Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_STATESET) -> HRESULT>,
    pub pfnSetPriority:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETPRIORITY) -> HRESULT>,
    pub pfnClear: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_CLEAR, UINT, *const D3DDDI_RECT) -> HRESULT,
    >,
    pub pfnUpdatePalette: Option<unsafe extern "system" fn(HANDLE, PVOID, PVOID) -> HRESULT>,
    pub pfnSetPalette: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnSetVertexShaderConst: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETVERTEXSHADERCONST, *const c_void) -> HRESULT,
    >,
    pub pfnMultiplyTransform:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETTRANSFORM) -> HRESULT>,
    pub pfnSetTransform:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETTRANSFORM) -> HRESULT>,
    pub pfnSetViewport:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_VIEWPORTINFO) -> HRESULT>,
    pub pfnSetZRange: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_ZRANGE) -> HRESULT>,
    pub pfnSetMaterial: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnSetLight: Option<unsafe extern "system" fn(HANDLE, PVOID, PVOID) -> HRESULT>,
    pub pfnCreateLight: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnDestroyLight: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnSetClipPlane:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETCLIPPLANE) -> HRESULT>,
    pub pfnGetInfo: Option<unsafe extern "system" fn(HANDLE, UINT, PVOID, UINT) -> HRESULT>,
    pub pfnLock: Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_LOCK) -> HRESULT>,
    pub pfnUnlock: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_UNLOCK) -> HRESULT>,
    pub pfnCreateResource:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATERESOURCE) -> HRESULT>,
    pub pfnDestroyResource: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnSetDisplayMode:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETDISPLAYMODE) -> HRESULT>,
    pub pfnPresent: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_PRESENT) -> HRESULT>,
    pub pfnFlush: Option<unsafe extern "system" fn(HANDLE) -> HRESULT>,
    pub pfnCreateVertexShaderFunc: Option<
        unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATEVERTEXSHADERFUNC, *const UINT) -> HRESULT,
    >,
    pub pfnDeleteVertexShaderFunc: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnSetVertexShaderFunc: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnCreateVertexShaderDecl: Option<
        unsafe extern "system" fn(
            HANDLE,
            *mut D3DDDIARG_CREATEVERTEXSHADERDECL,
            *const D3DDDIVERTEXELEMENT,
        ) -> HRESULT,
    >,
    pub pfnDeleteVertexShaderDecl: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnSetVertexShaderDecl: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnSetVertexShaderConstI: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETVERTEXSHADERCONST, *const i32) -> HRESULT,
    >,
    pub pfnSetVertexShaderConstB: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETVERTEXSHADERCONST, *const BOOL) -> HRESULT,
    >,
    pub pfnSetScissorRect:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDI_RECT) -> HRESULT>,
    pub pfnSetStreamSource:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETSTREAMSOURCE) -> HRESULT>,
    pub pfnSetStreamSourceFreq:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETSTREAMSOURCEFREQ) -> HRESULT>,
    pub pfnSetConvolutionKernelMono: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnComposeRects: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnBlt: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_BLT) -> HRESULT>,
    pub pfnColorFill:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_COLORFILL) -> HRESULT>,
    pub pfnDepthFill:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_DEPTHFILL) -> HRESULT>,
    pub pfnCreateQuery:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATEQUERY) -> HRESULT>,
    pub pfnDestroyQuery: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    pub pfnIssueQuery:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_ISSUEQUERY) -> HRESULT>,
    pub pfnGetQueryData:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_GETQUERYDATA) -> HRESULT>,
    pub pfnSetRenderTarget:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETRENDERTARGET) -> HRESULT>,
    pub pfnSetDepthStencil:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETDEPTHSTENCIL) -> HRESULT>,
    pub pfnGenerateMipSubLevels:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_GENERATEMIPSUBLEVELS) -> HRESULT>,
    pub pfnSetPixelShaderConstI: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETPIXELSHADERCONST, *const i32) -> HRESULT,
    >,
    pub pfnSetPixelShaderConstB: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_SETPIXELSHADERCONST, *const BOOL) -> HRESULT,
    >,
    pub pfnCreatePixelShader: Option<
        unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATEPIXELSHADER, *const UINT) -> HRESULT,
    >,
    pub pfnDeletePixelShader: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> HRESULT>,
    // Video / Overlay (22 pointers: Decode[7] + VideoProcess[6] + Extension[3] + Overlay[6])
    pub pfnCreateDecodeDevice: PVOID,
    pub pfnDestroyDecodeDevice: PVOID,
    pub pfnSetDecodeRenderTarget: PVOID,
    pub pfnDecodeBeginFrame: PVOID,
    pub pfnDecodeEndFrame: PVOID,
    pub pfnDecodeExecute: PVOID,
    pub pfnDecodeExtensionExecute: PVOID,
    pub pfnCreateVideoProcessDevice: PVOID,
    pub pfnDestroyVideoProcessDevice: PVOID,
    pub pfnVideoProcessBeginFrame: PVOID,
    pub pfnVideoProcessEndFrame: PVOID,
    pub pfnSetVideoProcessRenderTarget: PVOID,
    pub pfnVideoProcessBlt: PVOID,
    pub pfnCreateExtensionDevice: PVOID,
    pub pfnDestroyExtensionDevice: PVOID,
    pub pfnExtensionExecute: PVOID,
    pub pfnCreateOverlay: PVOID,
    pub pfnUpdateOverlay: PVOID,
    pub pfnFlipOverlay: PVOID,
    pub pfnGetOverlayColorControls: PVOID,
    pub pfnSetOverlayColorControls: PVOID,
    pub pfnDestroyOverlay: PVOID,
    pub pfnDestroyDevice: Option<unsafe extern "system" fn(HANDLE) -> HRESULT>,
    pub pfnQueryResourceResidency: Option<
        unsafe extern "system" fn(HANDLE, *const D3DDDIARG_QUERYRESOURCERESIDENCY) -> HRESULT,
    >,
    pub pfnOpenResource:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_OPENRESOURCE) -> HRESULT>,
    pub pfnGetCaptureAllocationHandle: PVOID,
    pub pfnCaptureToSysMem: PVOID,
    pub pfnLockAsync:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_LOCKASYNC) -> HRESULT>,
    pub pfnUnlockAsync:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_UNLOCKASYNC) -> HRESULT>,
    pub pfnRename: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_RENAME) -> HRESULT>,
    // Win7 (22 pointers: DXVAHD[7] + AuthChannel[5] + Crypto[9] + ResolveSharedResource)
    pub pfnCreateVideoProcessor: PVOID,
    pub pfnSetVideoProcessBltState: PVOID,
    pub pfnGetVideoProcessBltStatePrivate: PVOID,
    pub pfnSetVideoProcessStreamState: PVOID,
    pub pfnGetVideoProcessStreamStatePrivate: PVOID,
    pub pfnVideoProcessBltHD: PVOID,
    pub pfnDestroyVideoProcessor: PVOID,
    pub pfnCreateAuthenticatedChannel: PVOID,
    pub pfnAuthenticatedChannelKeyExchange: PVOID,
    pub pfnQueryAuthenticatedChannel: PVOID,
    pub pfnConfigureAuthenticatedChannel: PVOID,
    pub pfnDestroyAuthenticatedChannel: PVOID,
    pub pfnCreateCryptoSession: PVOID,
    pub pfnCryptoSessionKeyExchange: PVOID,
    pub pfnDestroyCryptoSession: PVOID,
    pub pfnEncryptionBlt: PVOID,
    pub pfnGetPitch: PVOID,
    pub pfnStartSessionKeyRefresh: PVOID,
    pub pfnFinishSessionKeyRefresh: PVOID,
    pub pfnGetEncryptionBltKey: PVOID,
    pub pfnDecryptionBlt: PVOID,
    pub pfnResolveSharedResource:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_RESOLVESHAREDRESOURCE) -> HRESULT>,
    // Win8 (10 pointers)
    pub pfnVolBlt1: PVOID,
    pub pfnBufBlt1: PVOID,
    pub pfnTexBlt1: PVOID,
    pub pfnDiscard: Option<unsafe extern "system" fn(HANDLE, *const D3DDDIARG_DISCARD) -> HRESULT>,
    pub pfnOfferResources: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnReclaimResources: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,
    pub pfnCheckDirectFlipSupport:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CHECKDIRECTFLIPSUPPORT) -> HRESULT>,
    pub pfnCreateResource2:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDIARG_CREATERESOURCE2) -> HRESULT>,
    pub pfnCheckMultiPlaneOverlaySupport: PVOID,
    pub pfnPresentMultiplaneOverlay: PVOID,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<D3DDDIARG_OPENADAPTER>() == 40);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, pAdapterCallbacks) == 16);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, pAdapterFuncs) == 24);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, DriverVersion) == 32);
    assert!(size_of::<D3DDDI_ADAPTERFUNCS>() == 24);
    assert!(size_of::<D3DDDIARG_GETCAPS>() == 32);
    assert!(size_of::<DDRAW_CAPS>() == 20);
    assert!(size_of::<DDRAW_MODE_SPECIFIC_CAPS>() == 28);
    assert!(size_of::<FORMATOP>() == 20);
    assert!(size_of::<DDIMULTISAMPLEQUALITYLEVELSDATA>() == 16);
    assert!(size_of::<D3DCAPS9>() == 304);
    assert!(offset_of!(D3DCAPS9, DevCaps) == 28);
    assert!(offset_of!(D3DCAPS9, VertexShaderVersion) == 196);
    assert!(offset_of!(D3DCAPS9, PixelShaderVersion) == 204);
    assert!(offset_of!(D3DCAPS9, DevCaps2) == 212);
    assert!(offset_of!(D3DCAPS9, VS20Caps) == 248);
    assert!(offset_of!(D3DCAPS9, PS20Caps) == 264);
    assert!(offset_of!(D3DCAPS9, MaxPixelShader30InstructionSlots) == 300);
    assert!(size_of::<D3DDDIARG_CREATEDEVICE>() == 96);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, pCallbacks) == 16);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, pDeviceFuncs) == 72);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, Flags) == 80);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, CommandBuffer) == 88);
    assert!(size_of::<D3DDDI_DEVICEFUNCS>() == 1048);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetRenderState) == 0);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetTextureStageState) == 24);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetTexture) == 32);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDrawPrimitive) == 80);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDrawIndexedPrimitive) == 88);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnTexBlt) == 144);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnClear) == 168);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetViewport) == 216);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnLock) == 280);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateResource) == 296);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnPresent) == 320);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnFlush) == 328);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateVertexShaderFunc) == 336);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateVertexShaderDecl) == 360);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetStreamSource) == 408);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnBlt) == 440);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnColorFill) == 448);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateQuery) == 464);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetRenderTarget) == 496);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreatePixelShader) == 536);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDestroyDevice) == 728);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnOpenResource) == 744);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnRename) == 784);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnResolveSharedResource) == 960);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateResource2) == 1024);
    assert!(size_of::<D3DDDI_SURFACEINFO>() == 32);
    assert!(size_of::<D3DDDIARG_CREATERESOURCE>() == 64);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE, hResource) == 48);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE, Flags) == 56);
    assert!(size_of::<D3DDDIARG_CREATERESOURCE2>() == 72);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE2, Flags2) == 64);
    assert!(size_of::<D3DDDIARG_OPENRESOURCE>() == 56);
    assert!(offset_of!(D3DDDIARG_OPENRESOURCE, hResource) == 40);
    assert!(size_of::<D3DDDIARG_LOCK>() == 64);
    assert!(offset_of!(D3DDDIARG_LOCK, pSurfData) == 40);
    assert!(offset_of!(D3DDDIARG_LOCK, Flags) == 56);
    assert!(size_of::<D3DDDIARG_UNLOCK>() == 16);
    assert!(size_of::<D3DDDIARG_LOCKASYNC>() == 72);
    assert!(size_of::<D3DDDIARG_UNLOCKASYNC>() == 16);
    assert!(size_of::<D3DDDIARG_RENAME>() == 32);
    assert!(size_of::<D3DDDIARG_PRESENT>() == 40);
    assert!(size_of::<D3DDDIARG_PRESENT1>() == 56);
    assert!(size_of::<D3DDDICB_PRESENT>() == 536);
    assert!(offset_of!(D3DDDICB_PRESENT, BroadcastContext) == 24);
    assert!(size_of::<D3DDDIARG_BLT>() == 72);
    assert!(size_of::<D3DDDIARG_TEXBLT>() == 48);
    assert!(size_of::<D3DDDIARG_COLORFILL>() == 40);
    assert!(size_of::<D3DDDIARG_DEPTHFILL>() == 32);
    assert!(size_of::<D3DDDIARG_CLEAR>() == 16);
    assert!(size_of::<D3DDDIARG_SETRENDERTARGET>() == 24);
    assert!(size_of::<D3DDDIARG_SETDEPTHSTENCIL>() == 8);
    assert!(size_of::<D3DDDIARG_VIEWPORTINFO>() == 16);
    assert!(size_of::<D3DDDIARG_ZRANGE>() == 8);
    assert!(size_of::<D3DDDIARG_RENDERSTATE>() == 8);
    assert!(size_of::<D3DDDIARG_TEXTURESTAGESTATE>() == 12);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCE>() == 24);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCEUM>() == 8);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCEFREQ>() == 8);
    assert!(size_of::<D3DDDIARG_SETINDICES>() == 16);
    assert!(size_of::<D3DDDIARG_DRAWPRIMITIVE>() == 12);
    assert!(size_of::<D3DDDIARG_DRAWPRIMITIVE2>() == 12);
    assert!(size_of::<D3DDDIARG_DRAWINDEXEDPRIMITIVE>() == 24);
    assert!(size_of::<D3DDDIARG_DRAWINDEXEDPRIMITIVE2>() == 24);
    assert!(size_of::<D3DDDIARG_CREATEVERTEXSHADERDECL>() == 16);
    assert!(size_of::<D3DDDIARG_CREATEVERTEXSHADERFUNC>() == 16);
    assert!(size_of::<D3DDDIARG_CREATEPIXELSHADER>() == 16);
    assert!(size_of::<D3DDDIARG_SETVERTEXSHADERCONST>() == 8);
    assert!(size_of::<D3DDDIARG_SETPIXELSHADERCONST>() == 8);
    assert!(size_of::<D3DDDIVERTEXELEMENT>() == 8);
    assert!(size_of::<D3DDDIARG_CREATEQUERY>() == 16);
    assert!(size_of::<D3DDDIARG_ISSUEQUERY>() == 16);
    assert!(size_of::<D3DDDIARG_GETQUERYDATA>() == 16);
    assert!(size_of::<D3DDDIARG_SETTRANSFORM>() == 68);
    assert!(size_of::<D3DDDIARG_UPDATESUBRESOURCEUP>() == 64);
    assert!(size_of::<D3DDDIARG_DISCARD>() == 32);
    assert!(size_of::<D3DDDIARG_CHECKDIRECTFLIPSUPPORT>() == 24);
    assert!(size_of::<D3DDDICB_LOCK>() == 48);
    assert!(size_of::<D3DDDICB_UNLOCK>() == 16);
};

#[cfg(target_pointer_width = "32")]
const _: () = {
    assert!(size_of::<D3DDDIARG_OPENADAPTER>() == 24);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, pAdapterCallbacks) == 12);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, pAdapterFuncs) == 16);
    assert!(offset_of!(D3DDDIARG_OPENADAPTER, DriverVersion) == 20);
    assert!(size_of::<D3DDDI_ADAPTERFUNCS>() == 12);
    assert!(size_of::<D3DDDIARG_GETCAPS>() == 16);
    assert!(size_of::<DDRAW_CAPS>() == 20);
    assert!(size_of::<DDRAW_MODE_SPECIFIC_CAPS>() == 28);
    assert!(size_of::<FORMATOP>() == 20);
    assert!(size_of::<DDIMULTISAMPLEQUALITYLEVELSDATA>() == 16);
    assert!(size_of::<D3DCAPS9>() == 304);
    assert!(offset_of!(D3DCAPS9, DevCaps) == 28);
    assert!(offset_of!(D3DCAPS9, VertexShaderVersion) == 196);
    assert!(offset_of!(D3DCAPS9, PixelShaderVersion) == 204);
    assert!(offset_of!(D3DCAPS9, DevCaps2) == 212);
    assert!(offset_of!(D3DCAPS9, VS20Caps) == 248);
    assert!(offset_of!(D3DCAPS9, PS20Caps) == 264);
    assert!(offset_of!(D3DCAPS9, MaxPixelShader30InstructionSlots) == 300);
    assert!(size_of::<D3DDDIARG_CREATEDEVICE>() == 56);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, pCallbacks) == 12);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, pDeviceFuncs) == 40);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, Flags) == 44);
    assert!(offset_of!(D3DDDIARG_CREATEDEVICE, CommandBuffer) == 48);
    assert!(size_of::<D3DDDI_DEVICEFUNCS>() == 524);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetRenderState) == 0);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetTextureStageState) == 12);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetTexture) == 16);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDrawPrimitive) == 40);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDrawIndexedPrimitive) == 44);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnTexBlt) == 72);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnClear) == 84);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetViewport) == 108);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnLock) == 140);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateResource) == 148);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnPresent) == 160);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnFlush) == 164);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateVertexShaderFunc) == 168);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateVertexShaderDecl) == 180);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetStreamSource) == 204);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnBlt) == 220);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnColorFill) == 224);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateQuery) == 232);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnSetRenderTarget) == 248);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreatePixelShader) == 268);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnDestroyDevice) == 364);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnOpenResource) == 372);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnRename) == 392);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnResolveSharedResource) == 480);
    assert!(offset_of!(D3DDDI_DEVICEFUNCS, pfnCreateResource2) == 512);
    assert!(size_of::<D3DDDI_SURFACEINFO>() == 24);
    assert!(size_of::<D3DDDIARG_CREATERESOURCE>() == 56);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE, hResource) == 44);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE, Flags) == 48);
    assert!(size_of::<D3DDDIARG_CREATERESOURCE2>() == 60);
    assert!(offset_of!(D3DDDIARG_CREATERESOURCE2, Flags2) == 56);
    assert!(size_of::<D3DDDIARG_OPENRESOURCE>() == 32);
    assert!(offset_of!(D3DDDIARG_OPENRESOURCE, hResource) == 20);
    assert!(size_of::<D3DDDIARG_LOCK>() == 48);
    assert!(offset_of!(D3DDDIARG_LOCK, pSurfData) == 32);
    assert!(offset_of!(D3DDDIARG_LOCK, Flags) == 44);
    assert!(size_of::<D3DDDIARG_UNLOCK>() == 12);
    assert!(size_of::<D3DDDIARG_LOCKASYNC>() == 64);
    assert!(size_of::<D3DDDIARG_UNLOCKASYNC>() == 12);
    assert!(size_of::<D3DDDIARG_RENAME>() == 24);
    assert!(size_of::<D3DDDIARG_PRESENT>() == 24);
    assert!(size_of::<D3DDDIARG_PRESENT1>() == 36);
    assert!(size_of::<D3DDDICB_PRESENT>() == 272);
    assert!(offset_of!(D3DDDICB_PRESENT, BroadcastContext) == 16);
    assert!(size_of::<D3DDDIARG_BLT>() == 56);
    assert!(size_of::<D3DDDIARG_TEXBLT>() == 36);
    assert!(size_of::<D3DDDIARG_COLORFILL>() == 32);
    assert!(size_of::<D3DDDIARG_DEPTHFILL>() == 28);
    assert!(size_of::<D3DDDIARG_CLEAR>() == 16);
    assert!(size_of::<D3DDDIARG_SETRENDERTARGET>() == 12);
    assert!(size_of::<D3DDDIARG_SETDEPTHSTENCIL>() == 4);
    assert!(size_of::<D3DDDIARG_VIEWPORTINFO>() == 16);
    assert!(size_of::<D3DDDIARG_ZRANGE>() == 8);
    assert!(size_of::<D3DDDIARG_RENDERSTATE>() == 8);
    assert!(size_of::<D3DDDIARG_TEXTURESTAGESTATE>() == 12);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCE>() == 16);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCEUM>() == 8);
    assert!(size_of::<D3DDDIARG_SETSTREAMSOURCEFREQ>() == 8);
    assert!(size_of::<D3DDDIARG_SETINDICES>() == 8);
    assert!(size_of::<D3DDDIARG_DRAWPRIMITIVE>() == 12);
    assert!(size_of::<D3DDDIARG_DRAWPRIMITIVE2>() == 12);
    assert!(size_of::<D3DDDIARG_DRAWINDEXEDPRIMITIVE>() == 24);
    assert!(size_of::<D3DDDIARG_DRAWINDEXEDPRIMITIVE2>() == 24);
    assert!(size_of::<D3DDDIARG_CREATEVERTEXSHADERDECL>() == 8);
    assert!(size_of::<D3DDDIARG_CREATEVERTEXSHADERFUNC>() == 8);
    assert!(size_of::<D3DDDIARG_CREATEPIXELSHADER>() == 8);
    assert!(size_of::<D3DDDIARG_SETVERTEXSHADERCONST>() == 8);
    assert!(size_of::<D3DDDIARG_SETPIXELSHADERCONST>() == 8);
    assert!(size_of::<D3DDDIVERTEXELEMENT>() == 8);
    assert!(size_of::<D3DDDIARG_CREATEQUERY>() == 8);
    assert!(size_of::<D3DDDIARG_ISSUEQUERY>() == 8);
    assert!(size_of::<D3DDDIARG_GETQUERYDATA>() == 8);
    assert!(size_of::<D3DDDIARG_SETTRANSFORM>() == 68);
    assert!(size_of::<D3DDDIARG_UPDATESUBRESOURCEUP>() == 48);
    assert!(size_of::<D3DDDIARG_DISCARD>() == 20);
    assert!(size_of::<D3DDDIARG_CHECKDIRECTFLIPSUPPORT>() == 16);
    assert!(size_of::<D3DDDICB_LOCK>() == 32);
    assert!(size_of::<D3DDDICB_UNLOCK>() == 8);
};
