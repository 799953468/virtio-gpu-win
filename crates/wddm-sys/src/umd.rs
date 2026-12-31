//! WDDM D3D10.2 / D3D11 User-Mode Display Driver (UMD) & D3DKMT FFI bindings.
//!
//! Structure sizes and offsets are verified against Microsoft WDK 10.0.26100 (`d3d10umddi.h`, `d3dumddi.h`, & `dxgiddi.h`).

use core::mem::{offset_of, size_of};
use crate::nt::*;

pub const D3D11_0_DDI_INTERFACE_VERSION: u32 = 0x000B_000A;
pub const D3D11_0_DDI_BUILD_VERSION: u32 = 2;
pub const D3D11_1_DDI_INTERFACE_VERSION: u32 = 0x000B_000F;
pub const D3D11_1_DDI_BUILD_VERSION: u32 = 0;
pub const D3DWDDM1_3_DDI_INTERFACE_VERSION: u32 = 0x000B_0010;
pub const D3DWDDM1_3_DDI_BUILD_VERSION: u32 = 1;
pub const D3DWDDM2_0_DDI_INTERFACE_VERSION: u32 = 0x000B_0020;
pub const D3DWDDM2_0_DDI_BUILD_VERSION: u32 = 9;

/// Combined 64-bit supported DDI version entries returned by `pfnGetSupportedVersions`.
pub const D3D11_0_DDI_SUPPORTED: u64 = ((D3D11_0_DDI_INTERFACE_VERSION as u64) << 32)
    | ((D3D11_0_DDI_BUILD_VERSION as u64) << 16);
pub const D3D11_1_DDI_SUPPORTED: u64 = ((D3D11_1_DDI_INTERFACE_VERSION as u64) << 32)
    | ((D3D11_1_DDI_BUILD_VERSION as u64) << 16);
pub const D3DWDDM1_3_DDI_SUPPORTED: u64 = ((D3DWDDM1_3_DDI_INTERFACE_VERSION as u64) << 32)
    | ((D3DWDDM1_3_DDI_BUILD_VERSION as u64) << 16);
pub const D3DWDDM2_0_DDI_SUPPORTED: u64 = ((D3DWDDM2_0_DDI_INTERFACE_VERSION as u64) << 32)
    | ((D3DWDDM2_0_DDI_BUILD_VERSION as u64) << 16);

// `D3D10_2DDICAPS_TYPE` values
pub const D3D11DDICAPS_THREADING: u32 = 128;
pub const D3D11DDICAPS_SHADER: u32 = 129;
pub const D3D11DDICAPS_3DPIPELINESUPPORT: u32 = 130;
pub const D3D11_1DDICAPS_D3D11_OPTIONS: u32 = 131;
pub const D3D11_1DDICAPS_ARCHITECTURE_INFO: u32 = 132;
pub const D3D11_1DDICAPS_SHADER_MIN_PRECISION_SUPPORT: u32 = 134;
pub const D3DWDDM1_3DDICAPS_D3D11_OPTIONS1: u32 = 136;
pub const D3DWDDM1_3DDICAPS_MARKER: u32 = 137;
pub const D3DWDDM2_0DDICAPS_D3D11_OPTIONS2: u32 = 143;
pub const D3DWDDM2_0DDICAPS_MEMORY_ARCHITECTURE: u32 = 145;
pub const D3DWDDM2_0DDICAPS_TEXTURE_LAYOUT: u32 = 149;
pub const D3DWDDM2_0DDICAPS_SWIZZLE_PATTERN: u32 = 150;
pub const D3DWDDM2_0DDICAPS_D3D11_OPTIONS3: u32 = 152;
pub const D3DWDDM2_0DDICAPS_GPUVA_CAPS: u32 = 153;
pub const D3DWDDM2_0DDICAPS_TEXTURE_LAYOUT1: u32 = 154;

// `D3D11DDI_SHADER_CAPS` bits
pub const D3D11DDICAPS_SHADER_DOUBLES: u32 = 0x1;
pub const D3D11DDICAPS_SHADER_COMPUTE_PLUS_RAW_AND_STRUCTURED_BUFFERS_IN_SHADER_4_X: u32 = 0x2;

// `D3D11DDI_3DPIPELINELEVEL` bitmasks
pub const D3D11DDI_3DPIPELINELEVEL_10_0_BIT: u32 = 1 << 0;
pub const D3D11DDI_3DPIPELINELEVEL_10_1_BIT: u32 = 1 << 1;
pub const D3D11DDI_3DPIPELINELEVEL_11_0_BIT: u32 = 1 << 2;
pub const D3D11_1DDI_3DPIPELINELEVEL_11_1_BIT: u32 = 1 << 3;
pub const D3D11_1DDI_3DPIPELINELEVEL_9_1_BIT: u32 = 1 << 4;
pub const D3D11_1DDI_3DPIPELINELEVEL_9_2_BIT: u32 = 1 << 5;
pub const D3D11_1DDI_3DPIPELINELEVEL_9_3_BIT: u32 = 1 << 6;

// `D3D11DDI_HANDLETYPE` values (used by `ClearView` and `Discard`)
pub const D3D10DDI_HT_RESOURCE: u32 = 0;
pub const D3D10DDI_HT_SHADERRESOURCEVIEW: u32 = 1;
pub const D3D10DDI_HT_RENDERTARGETVIEW: u32 = 2;
pub const D3D10DDI_HT_DEPTHSTENCILVIEW: u32 = 3;
pub const D3D11DDI_HT_UNORDEREDACCESSVIEW: u32 = 12;

// `D3D10DDIRESOURCE_TYPE` values
pub const D3D10DDIRESOURCE_BUFFER: u32 = 1;
pub const D3D10DDIRESOURCE_TEXTURE1D: u32 = 2;
pub const D3D10DDIRESOURCE_TEXTURE2D: u32 = 3;
pub const D3D10DDIRESOURCE_TEXTURE3D: u32 = 4;
pub const D3D10DDIRESOURCE_TEXTURECUBE: u32 = 5;
pub const D3D11DDIRESOURCE_BUFFEREX: u32 = 6;

// `D3D10_DDI_RESOURCE_BIND_FLAG` values
pub const D3D10_DDI_BIND_VERTEX_BUFFER: u32 = 0x0000_0001;
pub const D3D10_DDI_BIND_INDEX_BUFFER: u32 = 0x0000_0002;
pub const D3D10_DDI_BIND_CONSTANT_BUFFER: u32 = 0x0000_0004;
pub const D3D10_DDI_BIND_SHADER_RESOURCE: u32 = 0x0000_0008;
pub const D3D10_DDI_BIND_STREAM_OUTPUT: u32 = 0x0000_0010;
pub const D3D10_DDI_BIND_RENDER_TARGET: u32 = 0x0000_0020;
pub const D3D10_DDI_BIND_DEPTH_STENCIL: u32 = 0x0000_0040;
pub const D3D10_DDI_BIND_PRESENT: u32 = 0x0000_0080;
pub const D3D11_DDI_BIND_UNORDERED_ACCESS: u32 = 0x0000_0100;

// `D3D10_DDI_MAP_FLAG` & `D3D10_DDI_GET_DATA_FLAG` values (from `d3d10umddi.h`)
pub const D3D10_DDI_MAP_FLAG_DONOTWAIT: UINT = 0x0010_0000;
pub const D3D10_DDI_GET_DATA_DO_NOT_FLUSH: UINT = 0x0000_0001;

// D3D10/11 UMD & DXGI DDI status/error HRESULTs (from `dxgiddi.h` / `d3dumddi.h`)
pub const DXGI_DDI_ERR_WASSTILLDRAWING: HRESULT = 0x887A_000Au32 as i32;
pub const DXGI_ERROR_DEVICE_REMOVED: HRESULT = 0x887A_0005u32 as i32;
pub const DXGI_ERROR_DEVICE_RESET: HRESULT = 0x887A_0007u32 as i32;
pub const D3DDDIERR_DEVICEREMOVED: HRESULT = 0x8876_0870u32 as i32;

// `D3D10DDI_QUERY` enum values (from `d3d10umddi.h`)
pub const D3D10DDI_QUERY_EVENT: u32 = 0;
pub const D3D10DDI_QUERY_OCCLUSION: u32 = 1;
pub const D3D10DDI_QUERY_TIMESTAMP: u32 = 2;
pub const D3D10DDI_QUERY_TIMESTAMPDISJOINT: u32 = 3;
pub const D3D10DDI_QUERY_PIPELINESTATS: u32 = 4;
pub const D3D10DDI_QUERY_OCCLUSIONPREDICATE: u32 = 5;

/// `D3D10DDIARG_CREATEQUERY` (8 bytes, prefix of `D3DWDDM2_0DDIARG_CREATEQUERY`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDIARG_CREATEQUERY {
    pub Query: UINT,
    pub MiscFlags: UINT,
}

/// Union tail of `D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU` (64 bytes, 8-byte aligned).
#[repr(C)]
#[derive(Clone, Copy)]
pub union D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU_U {
    pub MonitoredFenceValueArray: *const u64,
    pub FenceValue: u64,
    pub Reserved: [u64; 8],
}

/// `D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU` (88 bytes on x64, 80 bytes on x86,
/// verified against WDK 10.0.26100 `d3dumddi.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU {
    pub hContext: HANDLE,
    pub ObjectCount: UINT,
    pub ObjectHandleArray: *const D3DKMT_HANDLE,
    pub u: D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU_U,
}

/// `D3D10_DDI_RESOURCE_MISC_FLAG` values (from `d3d10umddi.h`)
pub const D3D10_DDI_RESOURCE_MISC_SHARED: u32 = 0x0000_0002;
pub const D3D10_DDI_RESOURCE_MISC_DISCARD_ON_PRESENT: u32 = 0x0000_0008;
pub const D3D11_DDI_RESOURCE_MISC_SHARED_KEYEDMUTEX: u32 = 0x0000_0100;
pub const D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE: u32 = 0x0000_0200;
pub const D3D10_DDI_RESOURCE_MISC_REMOTE: u32 = 0x0000_0400;
pub const D3D11_1DDI_RESOURCE_MISC_RESTRICTED_CONTENT: u32 = 0x0000_0800;
pub const D3D11_1DDI_RESOURCE_MISC_RESTRICT_SHARED_RESOURCE_DRIVER: u32 = 0x0000_1000;
pub const D3DWDDM1_3DDI_RESOURCE_MISC_CROSS_ADAPTER: u32 = 0x0000_2000;
pub const D3DWDDM2_0DDI_RESOURCE_MISC_DISPLAYABLE_SURFACE: u32 = 0x0002_0000;

pub const D3DDDI_MAX_BROADCAST_CONTEXT: usize = 64;

// `D3D10_DDI_MAP` values
pub const D3D10_DDI_MAP_READ: u32 = 1;
pub const D3D10_DDI_MAP_WRITE: u32 = 2;
pub const D3D10_DDI_MAP_READWRITE: u32 = 3;
pub const D3D10_DDI_MAP_WRITE_DISCARD: u32 = 4;
pub const D3D10_DDI_MAP_WRITE_NOOVERWRITE: u32 = 5;

// `D3D10_DDI_FORMAT_SUPPORT_*` bits
pub const D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE: u32 = 0x0000_0001;
pub const D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET: u32 = 0x0000_0002;
pub const D3D10_DDI_FORMAT_SUPPORT_BLENDABLE: u32 = 0x0000_0004;
pub const D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET: u32 = 0x0000_0008;
pub const D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_LOAD: u32 = 0x0000_0010;
pub const D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER: u32 = 0x0000_0100;
pub const D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES: u32 = 0x0000_0200;
pub const D3D11_1DDI_FORMAT_SUPPORT_BUFFER: u32 = 0x0000_0400;
pub const D3D11_1DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP: u32 = 0x0000_2000;
pub const D3D11_1DDI_FORMAT_SUPPORT_SHADER_GATHER: u32 = 0x0000_4000;
pub const D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS: u32 = 0x0002_0000;
pub const D3D11_1DDI_FORMAT_SUPPORT_DISPLAY: u32 = 0x0020_0000;
pub const D3D10_DDI_FORMAT_SUPPORT_NOT_SUPPORTED: u32 = 0x8000_0000;

// `D3DWDDM1_3DDI_CHECK_MULTISAMPLE_QUALITY_LEVELS_FLAG_*`
pub const D3DWDDM1_3DDI_CHECK_MULTISAMPLE_QUALITY_LEVELS_TILED_RESOURCE: u32 = 0x0000_0001;

// `DXGI_DDI_PRIMARY_*` flags (`DXGI_DDI_PRIMARY_DESC::Flags` & `DriverFlags`)
pub const DXGI_DDI_PRIMARY_OPTIONAL: u32 = 0x1;
pub const DXGI_DDI_PRIMARY_NONPREROTATED: u32 = 0x2;
pub const DXGI_DDI_PRIMARY_STEREO: u32 = 0x4;
pub const DXGI_DDI_PRIMARY_INDIRECT: u32 = 0x8;
pub const DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT: u32 = 0x1;

// `DXGI_DDI_RESIDENCY_*`
pub const DXGI_DDI_RESIDENCY_FULLY_RESIDENT: u32 = 1;

/// Opaque handle wrappers matching `d3d10umddi.h` & `dxgiddi.h`.
pub type DXGI_DDI_HDEVICE = usize;
pub type DXGI_DDI_HRESOURCE = usize;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTADAPTER {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HADAPTER {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTDEVICE {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HDEVICE {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRESOURCE {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTRESOURCE {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HSHADER {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTSHADER {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRENDERTARGETVIEW {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTRENDERTARGETVIEW {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HDEPTHSTENCILVIEW {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTDEPTHSTENCILVIEW {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HSHADERRESOURCEVIEW {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTSHADERRESOURCEVIEW {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HELEMENTLAYOUT {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTELEMENTLAYOUT {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HBLENDSTATE {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTBLENDSTATE {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HDEPTHSTENCILSTATE {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTDEPTHSTENCILSTATE {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRASTERIZERSTATE {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTRASTERIZERSTATE {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HSAMPLER {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTSAMPLER {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HQUERY {
    pub pDrvPrivate: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTQUERY {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HRTCORELAYER {
    pub handle: PVOID,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_SAMPLE_DESC {
    pub Count: UINT,
    pub Quality: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_VIEWPORT {
    pub TopLeftX: f32,
    pub TopLeftY: f32,
    pub Width: f32,
    pub Height: f32,
    pub MinDepth: f32,
    pub MaxDepth: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_BOX {
    pub left: LONG,
    pub top: LONG,
    pub front: LONG,
    pub right: LONG,
    pub bottom: LONG,
    pub back: LONG,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_MIPINFO {
    pub TexelWidth: UINT,
    pub TexelHeight: UINT,
    pub TexelDepth: UINT,
    pub PhysicalWidth: UINT,
    pub PhysicalHeight: UINT,
    pub PhysicalDepth: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10_DDIARG_SUBRESOURCE_UP {
    pub pSysMem: PVOID,
    pub SysMemPitch: UINT,
    pub SysMemSlicePitch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10DDI_MAPPED_SUBRESOURCE {
    pub pData: PVOID,
    pub RowPitch: UINT,
    pub DepthPitch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_MODE_DESC {
    pub Width: UINT,
    pub Height: UINT,
    pub Format: UINT,
    pub RefreshRateNumerator: UINT,
    pub RefreshRateDenominator: UINT,
    pub ScanlineOrdering: UINT,
    pub Rotation: UINT,
    pub Scaling: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_PRIMARY_DESC {
    pub Flags: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub ModeDesc: DXGI_DDI_MODE_DESC,
    pub DriverFlags: UINT,
}

/// `D3D11DDIARG_CREATERESOURCE` (80 bytes on WDK 10.0.26100).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D11DDIARG_CREATERESOURCE {
    pub pMipInfoList: *const D3D10DDI_MIPINFO,
    pub pInitialDataUP: *const D3D10_DDIARG_SUBRESOURCE_UP,
    pub ResourceDimension: UINT,
    pub Usage: UINT,
    pub BindFlags: UINT,
    pub MapFlags: UINT,
    pub MiscFlags: UINT,
    pub Format: UINT,
    pub SampleDesc: DXGI_SAMPLE_DESC,
    pub MipLevels: UINT,
    pub ArraySize: UINT,
    pub pPrimaryDesc: *mut DXGI_DDI_PRIMARY_DESC,
    pub ByteStride: UINT,
    pub DecoderBufferType: UINT,
    pub TextureLayout: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDIARG_TEX2D_RENDERTARGETVIEW {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10DDIARG_CREATERENDERTARGETVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Tex2D: D3D10DDIARG_TEX2D_RENDERTARGETVIEW,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D11DDIARG_CREATEDEPTHSTENCILVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Flags: UINT,
    pub Tex2D: D3D10DDIARG_TEX2D_RENDERTARGETVIEW,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D11DDIARG_CREATESHADERRESOURCEVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Data: [UINT; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDIARG_INPUT_ELEMENT_DESC {
    pub InputSlot: UINT,
    pub AlignedByteOffset: UINT,
    pub Format: UINT,
    pub InputSlotClass: UINT,
    pub InstanceDataStepRate: UINT,
    pub InputRegister: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10DDIARG_CREATEELEMENTLAYOUT {
    pub pVertexElements: *const D3D10DDIARG_INPUT_ELEMENT_DESC,
    pub NumElements: UINT,
}

/// `DXGI_DDI_ARG_PRESENT` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_PRESENT {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub hSurfaceToPresent: DXGI_DDI_HRESOURCE,
    pub SrcSubResourceIndex: UINT,
    pub hDstResource: DXGI_DDI_HRESOURCE,
    pub DstSubResourceIndex: UINT,
    pub pDXGIContext: PVOID,
    pub Flags: UINT,
    pub FlipInterval: UINT,
}

/// `DXGI_DDI_ARG_BLT` (64 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_BLT {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub hDstResource: DXGI_DDI_HRESOURCE,
    pub DstSubresource: UINT,
    pub DstLeft: UINT,
    pub DstTop: UINT,
    pub DstRight: UINT,
    pub DstBottom: UINT,
    pub hSrcResource: DXGI_DDI_HRESOURCE,
    pub SrcSubresource: UINT,
    pub Flags: UINT,
    pub Rotate: UINT,
}

/// `DXGI_DDI_ARG_QUERYRESOURCERESIDENCY` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_QUERYRESOURCERESIDENCY {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub pResources: *const DXGI_DDI_HRESOURCE,
    pub pStatus: *mut UINT,
    pub Resources: SIZE_T,
}

/// `DXGI_DDI_ARG_RESOLVESHAREDRESOURCE` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_RESOLVESHAREDRESOURCE {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub hResource: DXGI_DDI_HRESOURCE,
}

/// `DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub pResources: *const DXGI_DDI_HRESOURCE,
    pub Resources: UINT,
}

/// `DXGIDDICB_PRESENT` (592 bytes on WDK 10.0.26100).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGIDDICB_PRESENT {
    pub hSrcAllocation: D3DKMT_HANDLE,
    pub hDstAllocation: D3DKMT_HANDLE,
    pub pDXGIContext: PVOID,
    pub hContext: HANDLE,
    pub BroadcastContextCount: UINT,
    pub BroadcastContext: [HANDLE; D3DDDI_MAX_BROADCAST_CONTEXT],
    pub BroadcastSrcAllocation: *mut D3DKMT_HANDLE,
    pub BroadcastDstAllocation: *mut D3DKMT_HANDLE,
    pub PrivateDriverDataSize: UINT,
    pub pPrivateDriverData: PVOID,
    pub bOptimizeForComposition: BOOLEAN,
    pub SyncIntervalOverrideValid: BOOL,
    pub SyncIntervalOverride: UINT,
}

/// `DXGI_DDI_BASE_CALLBACKS` (40 bytes on WDK 10.0.26100).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGI_DDI_BASE_CALLBACKS {
    pub pfnPresentCb:
        Option<unsafe extern "system" fn(HANDLE, *mut DXGIDDICB_PRESENT) -> HRESULT>,
    pub pfnPresentMultiplaneOverlayCb: PVOID,
    pub pfnPresentMultiplaneOverlay1Cb: PVOID,
    pub pfnSubmitPresentBltToHwQueueCb: PVOID,
    pub pfnSubmitPresentToHwQueueCb: PVOID,
}

/// `D3D10DDI_HKMRESOURCE` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDI_HKMRESOURCE {
    pub handle: D3DKMT_HANDLE,
}

/// `D3DDDI_ALLOCATIONINFO` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_ALLOCATIONINFO {
    pub hAllocation: D3DKMT_HANDLE,
    pub pSystemMem: PCVOID,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub Flags: UINT,
}

/// `D3DDDI_ALLOCATIONINFO2` (96 bytes; prefix 0..40 is binary-identical to `D3DDDI_ALLOCATIONINFO`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_ALLOCATIONINFO2 {
    pub hAllocation: D3DKMT_HANDLE,
    pub pSystemMem: PCVOID,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub Flags: UINT,
    pub GpuVirtualAddress: u64,
    pub Reserved: [usize; 6],
}

/// `D3DDDICB_ALLOCATE` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_ALLOCATE {
    pub pPrivateDriverData: PCVOID,
    pub PrivateDriverDataSize: UINT,
    pub hResource: HANDLE,
    pub hKMResource: D3DKMT_HANDLE,
    pub NumAllocations: UINT,
    pub pAllocationInfo: *mut D3DDDI_ALLOCATIONINFO,
}

/// `D3DDDICB_DEALLOCATE` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_DEALLOCATE {
    pub hResource: HANDLE,
    pub NumAllocations: UINT,
    pub HandleList: *const D3DKMT_HANDLE,
}

/// `D3DDDI_OPENALLOCATIONINFO` (24 bytes; prefix matches `D3DDDI_OPENALLOCATIONINFO2` for element `[0]`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_OPENALLOCATIONINFO {
    pub hAllocation: D3DKMT_HANDLE,
    pub pPrivateDriverData: PCVOID,
    pub PrivateDriverDataSize: UINT,
}

/// `D3D10DDIARG_OPENRESOURCE` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10DDIARG_OPENRESOURCE {
    pub NumAllocations: UINT,
    pub pOpenAllocationInfo: *const D3DDDI_OPENALLOCATIONINFO,
    pub hKMResource: D3D10DDI_HKMRESOURCE,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
}

/// `D3DDDICB_CREATECONTEXT` (96 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_CREATECONTEXT {
    pub NodeOrdinal: UINT,
    pub EngineAffinity: UINT,
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hContext: HANDLE,
    pub pCommandBuffer: PVOID,
    pub CommandBufferSize: UINT,
    pub pAllocationList: PVOID,
    pub AllocationListSize: UINT,
    pub pPatchLocationList: PVOID,
    pub PatchLocationListSize: UINT,
    pub CommandBuffer: u64,
}

/// `D3DDDICB_DESTROYCONTEXT` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_DESTROYCONTEXT {
    pub hContext: HANDLE,
}

/// `D3D11_1DDI_D3D11_OPTIONS_DATA` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_1DDI_D3D11_OPTIONS_DATA {
    pub OutputMergerLogicOp: BOOL,
    pub AssignDebugBinarySupport: BOOL,
}

/// `D3D11_1DDI_ARCHITECTURE_INFO_DATA` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_1DDI_ARCHITECTURE_INFO_DATA {
    pub TileBasedDeferredRenderer: BOOL,
}

/// `D3D11_DDI_SHADER_MIN_PRECISION_SUPPORT_DATA` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_DDI_SHADER_MIN_PRECISION_SUPPORT_DATA {
    pub PixelShaderMinPrecision: UINT,
    pub AllOtherStagesMinPrecision: UINT,
}

/// `D3DWDDM1_3DDI_D3D11_OPTIONS_DATA1` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM1_3DDI_D3D11_OPTIONS_DATA1 {
    pub TiledResourcesSupportFlags: UINT,
}

/// `D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS {
    pub UMA: BOOL,
    pub CacheCoherent: BOOL,
}

/// `D3DWDDM2_0DDI_TEXTURE_LAYOUT_CAPS` (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_TEXTURE_LAYOUT_CAPS {
    pub DeviceDependentLayoutCount: UINT,
    pub DeviceDependentSwizzleCount: UINT,
    pub Supports64KStandardSwizzle: BOOL,
}

/// `D3DWDDM2_0DDI_D3D11_OPTIONS2_DATA` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_D3D11_OPTIONS2_DATA {
    pub ConservativeRasterizationTier: UINT,
}

/// `D3DWDDM2_0DDI_D3D11_OPTIONS3_DATA` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_D3D11_OPTIONS3_DATA {
    pub VPAndRTArrayIndexFromAnyShaderFeedingRasterizer: BOOL,
}

/// `D3DWDDM2_0DDI_GPUVA_CAPS_DATA` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_GPUVA_CAPS_DATA {
    pub MaxGPUVirtualAddressBitsPerResource: UINT,
}

/// `D3D10_DDI_RENDER_TARGET_BLEND_DESC1` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_RENDER_TARGET_BLEND_DESC1 {
    pub BlendEnable: BOOL,
    pub SrcBlend: UINT,
    pub DestBlend: UINT,
    pub BlendOp: UINT,
    pub SrcBlendAlpha: UINT,
    pub DestBlendAlpha: UINT,
    pub BlendOpAlpha: UINT,
    pub RenderTargetWriteMask: u8,
}

/// `D3D10_1_DDI_BLEND_DESC` (264 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_1_DDI_BLEND_DESC {
    pub AlphaToCoverageEnable: BOOL,
    pub IndependentBlendEnable: BOOL,
    pub RenderTarget: [D3D10_DDI_RENDER_TARGET_BLEND_DESC1; 8],
}

/// `D3D11_1_DDI_RENDER_TARGET_BLEND_DESC` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_1_DDI_RENDER_TARGET_BLEND_DESC {
    pub BlendEnable: BOOL,
    pub LogicOpEnable: BOOL,
    pub SrcBlend: UINT,
    pub DestBlend: UINT,
    pub BlendOp: UINT,
    pub SrcBlendAlpha: UINT,
    pub DestBlendAlpha: UINT,
    pub BlendOpAlpha: UINT,
    pub LogicOp: UINT,
    pub RenderTargetWriteMask: u8,
}

/// `D3D11_1_DDI_BLEND_DESC` (328 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_1_DDI_BLEND_DESC {
    pub AlphaToCoverageEnable: BOOL,
    pub IndependentBlendEnable: BOOL,
    pub RenderTarget: [D3D11_1_DDI_RENDER_TARGET_BLEND_DESC; 8],
}

/// `D3D10_DDI_RASTERIZER_DESC` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_RASTERIZER_DESC {
    pub FillMode: UINT,
    pub CullMode: UINT,
    pub FrontCounterClockwise: BOOL,
    pub DepthBias: i32,
    pub DepthBiasClamp: f32,
    pub SlopeScaledDepthBias: f32,
    pub DepthClipEnable: BOOL,
    pub ScissorEnable: BOOL,
    pub MultisampleEnable: BOOL,
    pub AntialiasedLineEnable: BOOL,
}

/// `D3D11_1_DDI_RASTERIZER_DESC` (44 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D11_1_DDI_RASTERIZER_DESC {
    pub FillMode: UINT,
    pub CullMode: UINT,
    pub FrontCounterClockwise: BOOL,
    pub DepthBias: i32,
    pub DepthBiasClamp: f32,
    pub SlopeScaledDepthBias: f32,
    pub DepthClipEnable: BOOL,
    pub ScissorEnable: BOOL,
    pub MultisampleEnable: BOOL,
    pub AntialiasedLineEnable: BOOL,
    pub ForcedSampleCount: UINT,
}

/// `D3DWDDM2_0DDI_RASTERIZER_DESC` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_RASTERIZER_DESC {
    pub FillMode: UINT,
    pub CullMode: UINT,
    pub FrontCounterClockwise: BOOL,
    pub DepthBias: i32,
    pub DepthBiasClamp: f32,
    pub SlopeScaledDepthBias: f32,
    pub DepthClipEnable: BOOL,
    pub ScissorEnable: BOOL,
    pub MultisampleEnable: BOOL,
    pub AntialiasedLineEnable: BOOL,
    pub ForcedSampleCount: UINT,
    pub ConservativeRasterizationMode: UINT,
}

/// `D3D10_DDI_DEPTH_STENCILOP_DESC` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_DEPTH_STENCILOP_DESC {
    pub StencilFailOp: UINT,
    pub StencilDepthFailOp: UINT,
    pub StencilPassOp: UINT,
    pub StencilFunc: UINT,
}

/// `D3D10_DDI_DEPTH_STENCIL_DESC` (60 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_DEPTH_STENCIL_DESC {
    pub DepthEnable: BOOL,
    pub DepthWriteMask: UINT,
    pub DepthFunc: UINT,
    pub StencilEnable: BOOL,
    pub FrontEnable: BOOL,
    pub BackEnable: BOOL,
    pub StencilReadMask: u8,
    pub StencilWriteMask: u8,
    pub FrontFace: D3D10_DDI_DEPTH_STENCILOP_DESC,
    pub BackFace: D3D10_DDI_DEPTH_STENCILOP_DESC,
}

/// `D3D10_DDI_SAMPLER_DESC` (52 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10_DDI_SAMPLER_DESC {
    pub Filter: UINT,
    pub AddressU: UINT,
    pub AddressV: UINT,
    pub AddressW: UINT,
    pub MipLODBias: f32,
    pub MaxAnisotropy: UINT,
    pub ComparisonFunc: UINT,
    pub BorderColor: [f32; 4],
    pub MinLOD: f32,
    pub MaxLOD: f32,
}

/// `D3DWDDM2_0DDIARG_TEX2D_RENDERTARGETVIEW` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDIARG_TEX2D_RENDERTARGETVIEW {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
    pub PlaneSlice: UINT,
}

/// `D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Tex2D: D3DWDDM2_0DDIARG_TEX2D_RENDERTARGETVIEW,
}

/// `D3DWDDM2_0DDIARG_CREATESHADERRESOURCEVIEW` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DWDDM2_0DDIARG_CREATESHADERRESOURCEVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Data: [UINT; 5],
}

/// `D3DWDDM2_0DDIARG_CREATEUNORDEREDACCESSVIEW` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DWDDM2_0DDIARG_CREATEUNORDEREDACCESSVIEW {
    pub hDrvResource: D3D10DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Data: [UINT; 4],
}

/// `D3DWDDM2_0DDIARG_CREATEQUERY` (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDIARG_CREATEQUERY {
    pub Query: UINT,
    pub MiscFlags: UINT,
    pub ContextType: UINT,
}

/// `D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT {
    pub BaseOffset: u64,
    pub RowByteOffset: u16,
    pub ColumnOffset: u16,
    pub DepthOffset: u16,
    pub RowPitch: u64,
    pub DepthPitch: u64,
}

/// `DXGI_DDI_ARG_BLT1` (80 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_BLT1 {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub hDstResource: DXGI_DDI_HRESOURCE,
    pub DstSubresource: UINT,
    pub DstLeft: UINT,
    pub DstTop: UINT,
    pub DstRight: UINT,
    pub DstBottom: UINT,
    pub hSrcResource: DXGI_DDI_HRESOURCE,
    pub SrcSubresource: UINT,
    pub SrcLeft: UINT,
    pub SrcTop: UINT,
    pub SrcRight: UINT,
    pub SrcBottom: UINT,
    pub Flags: UINT,
    pub Rotate: UINT,
}

/// `DXGI_DDI_ARG_OFFERRESOURCES` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_OFFERRESOURCES {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub pResources: *const DXGI_DDI_HRESOURCE,
    pub Resources: UINT,
    pub Priority: UINT,
}

/// `DXGI_DDI_ARG_RECLAIMRESOURCES` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_RECLAIMRESOURCES {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub pResources: *const DXGI_DDI_HRESOURCE,
    pub pDiscarded: *mut BOOL,
    pub Resources: UINT,
}

/// `DXGI_DDI_ARG_PRESENTSURFACE` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_PRESENTSURFACE {
    pub hSurface: DXGI_DDI_HRESOURCE,
    pub SubResourceIndex: UINT,
}

/// `DXGI_DDI_ARG_PRESENT1` (80 bytes on WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_PRESENT1 {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub phSurfacesToPresent: *const DXGI_DDI_ARG_PRESENTSURFACE,
    pub SurfacesToPresent: UINT,
    pub hDstResource: DXGI_DDI_HRESOURCE,
    pub DstSubResourceIndex: UINT,
    pub pDXGIContext: PVOID,
    pub Flags: UINT,
    pub FlipInterval: UINT,
    pub Reserved: UINT,
    pub pDirtyRects: *const RECT,
    pub DirtyRects: UINT,
    pub BackBufferMultiplicity: UINT,
}

/// `DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub DesiredPresentDuration: UINT,
    pub ClosestSmallerDuration: UINT,
    pub ClosestLargerDuration: UINT,
}

/// `DXGI_DDI_ARG_TRIMRESIDENCYSET` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_TRIMRESIDENCYSET {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub TrimFlags: UINT,
    pub NumBytesToTrim: u64,
}

/// `DXGI_DDI_MULTIPLANE_OVERLAY_CAPS` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_MULTIPLANE_OVERLAY_CAPS {
    pub MaxPlanes: UINT,
    pub NumCapabilityGroups: UINT,
}

/// `DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub MultiplaneOverlayCaps: DXGI_DDI_MULTIPLANE_OVERLAY_CAPS,
}

/// `DXGI_DDI_MULTIPLANE_OVERLAY_GROUP_CAPS` (20 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_MULTIPLANE_OVERLAY_GROUP_CAPS {
    pub NumPlanes: UINT,
    pub MaxStretchFactor: f32,
    pub MaxShrinkFactor: f32,
    pub OverlayCaps: UINT,
    pub StereoCaps: UINT,
}

/// `DXGI_DDI_ARG_GETMULTIPLANEOVERLAYGROUPCAPS` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_GETMULTIPLANEOVERLAYGROUPCAPS {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub GroupIndex: UINT,
    pub MultiplaneOverlayGroupCaps: DXGI_DDI_MULTIPLANE_OVERLAY_GROUP_CAPS,
}

/// `DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYSUPPORT` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYSUPPORT {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub NumPlaneInfo: UINT,
    pub pPlaneInfo: PVOID,
    pub Supported: BOOL,
}

/// `DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT {
    pub hDevice: DXGI_DDI_HDEVICE,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub Format: UINT,
    pub ColorSpace: UINT,
    pub Supported: BOOL,
}

/// `D3DDDICB_OFFERALLOCATIONS` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_OFFERALLOCATIONS {
    pub pResources: *const HANDLE,
    pub HandleList: *const D3DKMT_HANDLE,
    pub NumAllocations: UINT,
    pub Priority: UINT,
}

/// `D3DDDICB_RECLAIMALLOCATIONS` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_RECLAIMALLOCATIONS {
    pub pResources: *const HANDLE,
    pub HandleList: *const D3DKMT_HANDLE,
    pub pDiscarded: *mut BOOL,
    pub NumAllocations: UINT,
}

/// `D3DDDICB_RECLAIMALLOCATIONS2` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_RECLAIMALLOCATIONS2 {
    pub PagingQueue: D3DKMT_HANDLE,
    pub NumAllocations: UINT,
    pub pResources: *const HANDLE,
    pub HandleList: *const D3DKMT_HANDLE,
    pub pDiscarded: *mut BOOL,
    pub PagingFenceValue: u64,
}

/// `D3DDDI_MAKERESIDENT` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDI_MAKERESIDENT {
    pub hPagingQueue: D3DKMT_HANDLE,
    pub NumAllocations: UINT,
    pub AllocationList: *const D3DKMT_HANDLE,
    pub PriorityList: *const UINT,
    pub Flags: UINT,
    pub PagingFenceValue: u64,
    pub NumBytesToTrim: u64,
}

/// `D3DDDICB_EVICT` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_EVICT {
    pub NumAllocations: UINT,
    pub AllocationList: *const D3DKMT_HANDLE,
    pub Flags: UINT,
    pub NumBytesToTrim: u64,
}

/// `D3DDDICB_CREATEPAGINGQUEUE` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_CREATEPAGINGQUEUE {
    pub Priority: UINT,
    pub hPagingQueue: D3DKMT_HANDLE,
    pub hSyncObject: D3DKMT_HANDLE,
    pub FenceValueCPUVirtualAddress: PVOID,
    pub PhysicalAdapterIndex: UINT,
}

/// `D3DDDI_DESTROYPAGINGQUEUE` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_DESTROYPAGINGQUEUE {
    pub hPagingQueue: D3DKMT_HANDLE,
}

/// `D3DDDICB_LOCK` (48 bytes on x64, WDDM 1.x fallback for `pfnLockCb`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_LOCK {
    pub hAllocation: D3DKMT_HANDLE,
    pub PrivateDriverData: UINT,
    pub NumPages: UINT,
    pub pPages: *const UINT,
    pub pData: PVOID,
    pub Flags: UINT,
    pub GpuVirtualAddress: u64,
}

/// `D3DDDICB_UNLOCK` (16 bytes on x64, WDDM 1.x fallback for `pfnUnlockCb`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_UNLOCK {
    pub NumAllocations: UINT,
    pub phAllocations: *const D3DKMT_HANDLE,
}

/// `D3DDDICB_LOCK2` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_LOCK2 {
    pub hAllocation: D3DKMT_HANDLE,
    pub Flags: UINT,
    pub pData: PVOID,
}

/// `D3DDDICB_UNLOCK2` (4 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDICB_UNLOCK2 {
    pub hAllocation: D3DKMT_HANDLE,
}

/// `D3DDDI_MAPGPUVIRTUALADDRESS` (104 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_MAPGPUVIRTUALADDRESS {
    pub hPagingQueue: D3DKMT_HANDLE,
    pub BaseAddress: u64,
    pub MinimumAddress: u64,
    pub MaximumAddress: u64,
    pub hAllocation: D3DKMT_HANDLE,
    pub OffsetInPages: u64,
    pub SizeInPages: u64,
    pub Protection: u64,
    pub DriverProtection: u64,
    pub Reserved0: UINT,
    pub Reserved1: u64,
    pub VirtualAddress: u64,
    pub PagingFenceValue: u64,
}

/// `D3DDDICB_FREEGPUVIRTUALADDRESS` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDICB_FREEGPUVIRTUALADDRESS {
    pub BaseAddress: u64,
    pub Size: u64,
}

/// `D3DDDICB_CREATECONTEXTVIRTUAL` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_CREATECONTEXTVIRTUAL {
    pub NodeOrdinal: UINT,
    pub EngineAffinity: UINT,
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hContext: HANDLE,
}

/// `D3DDDICB_SUBMITCOMMAND` (704 bytes, verified against WDK 10.0.26100 `d3dumddi.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDICB_SUBMITCOMMAND {
    pub Commands: u64,                             // 0 (D3DGPU_VIRTUAL_ADDRESS)
    pub CommandLength: UINT,                       // 8
    pub Flags: UINT,                               // 12 (D3DDDICB_SUBMITCOMMANDFLAGS)
    pub BroadcastContextCount: UINT,               // 16
    pub BroadcastContext: [HANDLE; 64],            // 24 (D3DDDI_MAX_BROADCAST_CONTEXT = 64)
    pub pPrivateDriverData: PVOID,                 // 536
    pub PrivateDriverDataSize: UINT,               // 544
    pub NumPrimaries: UINT,                        // 548
    pub WrittenPrimaries: [D3DKMT_HANDLE; 16],     // 552 (D3DDDI_MAX_WRITTEN_PRIMARIES = 16)
    pub MarkerLogType: UINT,                       // 616
    pub RenderCBSequence: UINT,                    // 620
    pub MarkerSequenceSizes: [UINT; 5],            // 624..644
    pub MarkerSequencePtrs: [PCVOID; 4],           // 648..680
    pub Reserved: UINT,                            // 680
    pub NumHistoryBuffers: UINT,                   // 684
    pub HistoryBufferArray: *mut D3DKMT_HANDLE,    // 688
    pub pReserved: PVOID,                          // 696
}

/// `D3DDDICB_DEALLOCATE2` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_DEALLOCATE2 {
    pub hResource: HANDLE,
    pub NumAllocations: UINT,
    pub HandleList: *const D3DKMT_HANDLE,
    pub Flags: UINT,
}

/// `DXGI1_1_DDI_BASE_FUNCTIONS` (64 bytes, first 56 bytes match `DXGI_DDI_BASE_FUNCTIONS`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGI1_1_DDI_BASE_FUNCTIONS {
    pub pfnPresent: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_PRESENT) -> HRESULT>,
    pub pfnGetGammaCaps: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,
    pub pfnSetDisplayMode: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,
    pub pfnSetResourcePriority: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,
    pub pfnQueryResourceResidency:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_QUERYRESOURCERESIDENCY) -> HRESULT>,
    pub pfnRotateResourceIdentities: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES) -> HRESULT,
    >,
    pub pfnBlt: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_BLT) -> HRESULT>,
    pub pfnResolveSharedResource:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_RESOLVESHAREDRESOURCE) -> HRESULT>,
}

/// `DXGI1_2_DDI_BASE_FUNCTIONS` (120 bytes = 15 pointers).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGI1_2_DDI_BASE_FUNCTIONS {
    pub base: DXGI1_1_DDI_BASE_FUNCTIONS,                                                   // 0..64
    pub pfnBlt1: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_BLT1) -> HRESULT>,      // 64
    pub pfnOfferResources:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_OFFERRESOURCES) -> HRESULT>,     // 72
    pub pfnReclaimResources:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_RECLAIMRESOURCES) -> HRESULT>,   // 80
    pub pfnGetMultiplaneOverlayCaps: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS) -> HRESULT,
    >,                                                                                      // 88
    pub pfnGetMultiplaneOverlayFilterRange: Option<unsafe extern "system" fn(PVOID) -> HRESULT>, // 96
    pub pfnCheckMultiplaneOverlaySupport: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYSUPPORT) -> HRESULT,
    >,                                                                                      // 104
    pub pfnPresentMultiplaneOverlay: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,   // 112
}

/// `DXGI1_3_DDI_BASE_FUNCTIONS` (144 bytes = 18 pointers).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGI1_3_DDI_BASE_FUNCTIONS {
    pub base: DXGI1_1_DDI_BASE_FUNCTIONS,                                                   // 0..64
    pub pfnBlt1: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_BLT1) -> HRESULT>,      // 64
    pub pfnOfferResources:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_OFFERRESOURCES) -> HRESULT>,     // 72
    pub pfnReclaimResources:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_RECLAIMRESOURCES) -> HRESULT>,   // 80
    pub pfnGetMultiplaneOverlayCaps: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS) -> HRESULT,
    >,                                                                                      // 88
    pub pfnGetMultiplaneOverlayGroupCaps: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_GETMULTIPLANEOVERLAYGROUPCAPS) -> HRESULT,
    >,                                                                                      // 96
    pub pfnReserved1: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,                  // 104
    pub pfnPresentMultiplaneOverlay: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,   // 112
    pub pfnReserved2: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,                  // 120
    pub pfnPresent1: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_PRESENT1) -> HRESULT>, // 128
    pub pfnCheckPresentDurationSupport: Option<
        unsafe extern "system" fn(*mut DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT) -> HRESULT,
    >,                                                                                      // 136
}

/// `DXGI1_4_DDI_BASE_FUNCTIONS` (168 bytes = 21 pointers).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGI1_4_DDI_BASE_FUNCTIONS {
    pub base1_3: DXGI1_3_DDI_BASE_FUNCTIONS,                                                // 0..144
    pub pfnTrimResidencySet:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_TRIMRESIDENCYSET) -> HRESULT>,   // 144
    pub pfnCheckMultiplaneOverlayColorSpaceSupport: Option<
        unsafe extern "system" fn(
            *mut DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT,
        ) -> HRESULT,
    >,                                                                                      // 152
    pub pfnPresentMultiplaneOverlay1: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,  // 160
}

/// `D3DDDICB_QUERYADAPTERINFO` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_QUERYADAPTERINFO {
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
}

/// `D3DDDI_ADAPTERCALLBACKS` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDI_ADAPTERCALLBACKS {
    pub pfnQueryAdapterInfoCb: Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_QUERYADAPTERINFO) -> HRESULT>,
    pub pfnGetMultisampleMethodListCb: PVOID,
    pub pfnQueryAdapterInfoCb2: PVOID,
}

/// `D3DDDICB_ESCAPE` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DDDICB_ESCAPE {
    pub hDevice: HANDLE,
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hContext: HANDLE,
}

/// `D3DDDI_DEVICECALLBACKS` (520 bytes, exposing WDDM 1.x + WDDM 2.0 kernel-thunk callback slots).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DDDI_DEVICECALLBACKS {
    pub pfnAllocateCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_ALLOCATE) -> HRESULT>, // 0
    pub pfnDeallocateCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_DEALLOCATE) -> HRESULT>, // 8
    pub pfnSetPriorityCb: PVOID,                                                // 16
    pub pfnQueryResidencyCb: PVOID,                                             // 24
    pub pfnSetDisplayModeCb: PVOID,                                             // 32
    pub pfnPresentCb: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>, // 40
    pub pfnRenderCb: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,  // 48
    pub pfnLockCb: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,    // 56
    pub pfnUnlockCb: Option<unsafe extern "system" fn(HANDLE, PVOID) -> HRESULT>,  // 64
    pub pfnEscapeCb: Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_ESCAPE) -> HRESULT>, // 72
    pub pfnCreateOverlayCb: PVOID,                                              // 80
    pub pfnUpdateOverlayCb: PVOID,                                              // 88
    pub pfnFlipOverlayCb: PVOID,                                                // 96
    pub pfnDestroyOverlayCb: PVOID,                                             // 104
    pub pfnCreateContextCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_CREATECONTEXT) -> HRESULT>, // 112
    pub pfnDestroyContextCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_DESTROYCONTEXT) -> HRESULT>, // 120
    pub pfnCreateSynchronizationObjectCb: PVOID,                                // 128
    pub pfnDestroySynchronizationObjectCb: PVOID,                               // 136
    pub pfnWaitForSynchronizationObjectCb: PVOID,                               // 144
    pub pfnSignalSynchronizationObjectCb: PVOID,                                // 152
    pub pfnSetAsyncCallbacksCb: PVOID,                                          // 160
    pub pfnSetDisplayPrivateDriverFormatCb: PVOID,                              // 168
    // Win8 callbacks
    pub pfnOfferAllocationsCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_OFFERALLOCATIONS) -> HRESULT>, // 176
    pub pfnReclaimAllocationsCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_RECLAIMALLOCATIONS) -> HRESULT>, // 184
    pub pfnCreateSynchronizationObject2Cb: PVOID,                               // 192
    pub pfnWaitForSynchronizationObject2Cb: PVOID,                              // 200
    pub pfnSignalSynchronizationObject2Cb: PVOID,                               // 208
    pub pfnPresentMultiPlaneOverlayCb: PVOID,                                   // 216
    // WDDM 1.3 callback
    pub pfnLogUMDMarkerCb: PVOID,                                               // 224
    // WDDM 2.0 callbacks
    pub pfnMakeResidentCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDI_MAKERESIDENT) -> HRESULT>, // 232
    pub pfnEvictCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_EVICT) -> HRESULT>, // 240
    pub pfnWaitForSynchronizationObjectFromCpuCb: PVOID,                        // 248
    pub pfnSignalSynchronizationObjectFromCpuCb: PVOID,                         // 256
    pub pfnWaitForSynchronizationObjectFromGpuCb: Option<
        unsafe extern "system" fn(
            HANDLE,
            *const D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU,
        ) -> HRESULT,
    >, // 264
    pub pfnSignalSynchronizationObjectFromGpuCb: PVOID,                         // 272
    pub pfnCreatePagingQueueCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_CREATEPAGINGQUEUE) -> HRESULT>, // 280
    pub pfnDestroyPagingQueueCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDI_DESTROYPAGINGQUEUE) -> HRESULT>, // 288
    pub pfnLock2Cb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_LOCK2) -> HRESULT>, // 296
    pub pfnUnlock2Cb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_UNLOCK2) -> HRESULT>, // 304
    pub pfnInvalidateCacheCb: PVOID,                                            // 312
    pub pfnReserveGpuVirtualAddressCb: PVOID,                                   // 320
    pub pfnMapGpuVirtualAddressCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDI_MAPGPUVIRTUALADDRESS) -> HRESULT>, // 328
    pub pfnFreeGpuVirtualAddressCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_FREEGPUVIRTUALADDRESS) -> HRESULT>, // 336
    pub pfnUpdateGpuVirtualAddressCb: PVOID,                                    // 344
    pub pfnCreateContextVirtualCb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_CREATECONTEXTVIRTUAL) -> HRESULT>, // 352
    pub pfnSubmitCommandCb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_SUBMITCOMMAND) -> HRESULT>, // 360
    pub pfnDeallocate2Cb:
        Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_DEALLOCATE2) -> HRESULT>, // 368
    pub pfnSignalSynchronizationObjectFromGpu2Cb: PVOID,                        // 376
    pub pfnReclaimAllocations2Cb:
        Option<unsafe extern "system" fn(HANDLE, *mut D3DDDICB_RECLAIMALLOCATIONS2) -> HRESULT>, // 384
    pub pfnGetResourcePresentPrivateDriverDataCb: PVOID,                        // 392
    pub ReservedRest: [PVOID; 15],                                              // 400..520
}

/// `D3D10_2DDIARG_GETCAPS` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D10_2DDIARG_GETCAPS {
    pub Type: UINT,
    pub pInfo: PVOID,
    pub pData: PVOID,
    pub DataSize: UINT,
}

/// `D3D10DDIARG_CALCPRIVATEDEVICESIZE` (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D10DDIARG_CALCPRIVATEDEVICESIZE {
    pub Interface: UINT,
    pub Version: UINT,
    pub Flags: UINT,
}

/// `DXGI_DDI_BASE_ARGS` (16 bytes: `pDXGIBaseCallbacks` + `pDXGIDDIBaseFunctions`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGI_DDI_BASE_ARGS {
    pub pDXGIBaseCallbacks: *const DXGI_DDI_BASE_CALLBACKS,
    pub pDXGIDDIBaseFunctions: *mut DXGI1_1_DDI_BASE_FUNCTIONS,
}

/// `D3D10DDIARG_CREATEDEVICE` (88 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D10DDIARG_CREATEDEVICE {
    pub hRTDevice: D3D10DDI_HRTDEVICE,                   // 0
    pub Interface: UINT,                                 // 8
    pub Version: UINT,                                   // 12
    pub pKTCallbacks: *const D3DDDI_DEVICECALLBACKS,     // 16
    pub p11DeviceFuncs: *mut D3D11DDI_DEVICEFUNCS,       // 24
    pub hDrvDevice: D3D10DDI_HDEVICE,                    // 32
    pub DXGIBaseDDI: DXGI_DDI_BASE_ARGS,                 // 40 (16 bytes -> 56)
    pub hRTCoreLayer: D3D10DDI_HRTCORELAYER,             // 56
    pub p11UMCallbacks: PCVOID,                          // 64
    pub Flags: UINT,                                     // 72
    pub ppfnRetrieveSubObject: PVOID,                    // 80
}

/// `D3D10_2DDI_ADAPTERFUNCS` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D10_2DDI_ADAPTERFUNCS {
    pub pfnCalcPrivateDeviceSize: Option<
        unsafe extern "system" fn(D3D10DDI_HADAPTER, *const D3D10DDIARG_CALCPRIVATEDEVICESIZE) -> SIZE_T,
    >,
    pub pfnCreateDevice: Option<
        unsafe extern "system" fn(D3D10DDI_HADAPTER, *mut D3D10DDIARG_CREATEDEVICE) -> HRESULT,
    >,
    pub pfnCloseAdapter: Option<unsafe extern "system" fn(D3D10DDI_HADAPTER) -> HRESULT>,
    pub pfnGetSupportedVersions: Option<
        unsafe extern "system" fn(D3D10DDI_HADAPTER, *mut u32, *mut u64) -> HRESULT,
    >,
    pub pfnGetCaps: Option<
        unsafe extern "system" fn(D3D10DDI_HADAPTER, *const D3D10_2DDIARG_GETCAPS) -> HRESULT,
    >,
}

/// `D3D10DDIARG_OPENADAPTER` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D10DDIARG_OPENADAPTER {
    pub hRTAdapter: D3D10DDI_HRTADAPTER,
    pub hAdapter: D3D10DDI_HADAPTER,
    pub Interface: UINT,
    pub Version: UINT,
    pub pAdapterCallbacks: *const D3DDDI_ADAPTERCALLBACKS,
    pub pAdapterFuncs_2: *mut D3D10_2DDI_ADAPTERFUNCS,
}

/// `D3D11DDI_DEVICEFUNCS` (150 function pointers = 1200 bytes, matching `d3d10umddi.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D11DDI_DEVICEFUNCS {
    // 0..17: High-frequency
    pub pfnDefaultConstantBufferUpdateSubresourceUP: PVOID, // 0  (0)
    pub pfnVsSetConstantBuffers: PVOID,                     // 1  (8)
    pub pfnPsSetShaderResources: PVOID,                     // 2  (16)
    pub pfnPsSetShader: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HSHADER)>, // 3 (24)
    pub pfnPsSetSamplers: PVOID,                            // 4  (32)
    pub pfnVsSetShader: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HSHADER)>, // 5 (40)
    pub pfnDrawIndexed: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, i32)>,  // 6 (48)
    pub pfnDraw: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT)>,              // 7 (56)
    pub pfnDynamicIABufferMapNoOverwrite: PVOID,            // 8  (64)
    pub pfnDynamicIABufferUnmap: PVOID,                     // 9  (72)
    pub pfnDynamicConstantBufferMapDiscard: PVOID,          // 10 (80)
    pub pfnDynamicIABufferMapDiscard: PVOID,                // 11 (88)
    pub pfnDynamicConstantBufferUnmap: PVOID,               // 12 (96)
    pub pfnPsSetConstantBuffers: PVOID,                     // 13 (104)
    pub pfnIaSetInputLayout: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HELEMENTLAYOUT)>, // 14 (112)
    pub pfnIaSetVertexBuffers: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, *const D3D10DDI_HRESOURCE, *const UINT, *const UINT)>, // 15 (120)
    pub pfnIaSetIndexBuffer: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT, UINT)>, // 16 (128)

    // 17..52: Middle-frequency
    pub pfnDrawIndexedInstanced: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, UINT, i32, UINT)>, // 17 (136)
    pub pfnDrawInstanced: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, UINT, UINT)>,             // 18 (144)
    pub pfnDynamicResourceMapDiscard: PVOID,                // 19 (152)
    pub pfnDynamicResourceUnmap: PVOID,                     // 20 (160)
    pub pfnGsSetConstantBuffers: PVOID,                     // 21 (168)
    pub pfnGsSetShader: PVOID,                              // 22 (176)
    pub pfnIaSetTopology: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT)>, // 23 (184)
    pub pfnStagingResourceMap: PVOID,                       // 24 (192)
    pub pfnStagingResourceUnmap: PVOID,                     // 25 (200)
    pub pfnVsSetShaderResources: PVOID,                     // 26 (208)
    pub pfnVsSetSamplers: PVOID,                            // 27 (216)
    pub pfnGsSetShaderResources: PVOID,                     // 28 (224)
    pub pfnGsSetSamplers: PVOID,                            // 29 (232)
    pub pfnSetRenderTargets: PVOID,                         // 30 (240)
    pub pfnShaderResourceViewReadAfterWriteHazard: PVOID,   // 31 (248)
    pub pfnResourceReadAfterWriteHazard: PVOID,             // 32 (256)
    pub pfnSetBlendState: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HBLENDSTATE, *const [f32; 4], UINT)>, // 33 (264)
    pub pfnSetDepthStencilState: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HDEPTHSTENCILSTATE, UINT)>,   // 34 (272)
    pub pfnSetRasterizerState: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRASTERIZERSTATE)>,             // 35 (280)
    pub pfnQueryEnd: PVOID,                                 // 36 (288)
    pub pfnQueryBegin: PVOID,                               // 37 (296)
    pub pfnResourceCopyRegion: PVOID,                       // 38 (304)
    pub pfnResourceUpdateSubresourceUP: PVOID,              // 39 (312)
    pub pfnSoSetTargets: PVOID,                             // 40 (320)
    pub pfnDrawAuto: PVOID,                                 // 41 (328)
    pub pfnSetViewports: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, *const D3D10_DDI_VIEWPORT)>, // 42 (336)
    pub pfnSetScissorRects: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, *const RECT)>,            // 43 (344)
    pub pfnClearRenderTargetView: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRENDERTARGETVIEW, *const [f32; 4])>, // 44 (352)
    pub pfnClearDepthStencilView: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HDEPTHSTENCILVIEW, UINT, f32, u8)>,   // 45 (360)
    pub pfnSetPredication: PVOID,                           // 46 (368)
    pub pfnQueryGetData: PVOID,                             // 47 (376)
    pub pfnFlush: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE)>, // 48 (384)
    pub pfnGenMips: PVOID,                                  // 49 (392)
    pub pfnResourceCopy: PVOID,                             // 50 (400)
    pub pfnResourceResolveSubresource: PVOID,               // 51 (408)

    // 52..100: Infrequent resource/state/shader management
    pub pfnResourceMap: PVOID,                              // 52 (416)
    pub pfnResourceUnmap: PVOID,                            // 53 (424)
    pub pfnResourceIsStagingBusy: PVOID,                    // 54 (432)
    pub pfnRelocateDeviceFuncs: PVOID,                      // 55 (440)
    pub pfnCalcPrivateResourceSize: PVOID,                  // 56 (448)
    pub pfnCalcPrivateOpenedResourceSize: PVOID,            // 57 (456)
    pub pfnCreateResource: PVOID,                           // 58 (464)
    pub pfnOpenResource: PVOID,                             // 59 (472)
    pub pfnDestroyResource: PVOID,                          // 60 (480)
    pub pfnCalcPrivateShaderResourceViewSize: PVOID,        // 61 (488)
    pub pfnCreateShaderResourceView: PVOID,                 // 62 (496)
    pub pfnDestroyShaderResourceView: PVOID,                // 63 (504)
    pub pfnCalcPrivateRenderTargetViewSize: PVOID,          // 64 (512)
    pub pfnCreateRenderTargetView: PVOID,                   // 65 (520)
    pub pfnDestroyRenderTargetView: PVOID,                  // 66 (528)
    pub pfnCalcPrivateDepthStencilViewSize: PVOID,          // 67 (536)
    pub pfnCreateDepthStencilView: PVOID,                   // 68 (544)
    pub pfnDestroyDepthStencilView: PVOID,                  // 69 (552)
    pub pfnCalcPrivateElementLayoutSize: PVOID,             // 70 (560)
    pub pfnCreateElementLayout: PVOID,                      // 71 (568)
    pub pfnDestroyElementLayout: PVOID,                     // 72 (576)
    pub pfnCalcPrivateBlendStateSize: PVOID,                // 73 (584)
    pub pfnCreateBlendState: PVOID,                         // 74 (592)
    pub pfnDestroyBlendState: PVOID,                        // 75 (600)
    pub pfnCalcPrivateDepthStencilStateSize: PVOID,         // 76 (608)
    pub pfnCreateDepthStencilState: PVOID,                  // 77 (616)
    pub pfnDestroyDepthStencilState: PVOID,                 // 78 (624)
    pub pfnCalcPrivateRasterizerStateSize: PVOID,           // 79 (632)
    pub pfnCreateRasterizerState: PVOID,                    // 80 (640)
    pub pfnDestroyRasterizerState: PVOID,                   // 81 (648)
    pub pfnCalcPrivateShaderSize: PVOID,                    // 82 (656)
    pub pfnCreateVertexShader: PVOID,                       // 83 (664)
    pub pfnCreateGeometryShader: PVOID,                     // 84 (672)
    pub pfnCreatePixelShader: PVOID,                        // 85 (680)
    pub pfnCalcPrivateGeometryShaderWithStreamOutput: PVOID,// 86 (688)
    pub pfnCreateGeometryShaderWithStreamOutput: PVOID,     // 87 (696)
    pub pfnDestroyShader: PVOID,                            // 88 (704)
    pub pfnCalcPrivateSamplerSize: PVOID,                   // 89 (712)
    pub pfnCreateSampler: PVOID,                            // 90 (720)
    pub pfnDestroySampler: PVOID,                           // 91 (728)
    pub pfnCalcPrivateQuerySize: PVOID,                     // 92 (736)
    pub pfnCreateQuery: PVOID,                              // 93 (744)
    pub pfnDestroyQuery: PVOID,                             // 94 (752)
    pub pfnCheckFormatSupport: PVOID,                       // 95 (760)
    pub pfnCheckMultisampleQualityLevels: PVOID,            // 96 (768)
    pub pfnCheckCounterInfo: PVOID,                         // 97 (776)
    pub pfnCheckCounter: PVOID,                             // 98 (784)
    pub pfnDestroyDevice: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE)>, // 99 (792)
    pub pfnSetTextFilterSize: PVOID,                        // 100 (800)

    // 101..150: D3D10.1 + D3D11.0 entries
    pub pfnResourceConvert: PVOID,                          // 101 (808)
    pub pfnResourceConvertRegion: PVOID,                    // 102 (816)
    pub pfnDrawIndexedInstancedIndirect: PVOID,             // 103 (824)
    pub pfnDrawInstancedIndirect: PVOID,                    // 104 (832)
    pub pfnCommandListExecute: PVOID,                       // 105 (840)
    pub pfnHsSetShaderResources: PVOID,                     // 106 (848)
    pub pfnHsSetShader: PVOID,                              // 107 (856)
    pub pfnHsSetSamplers: PVOID,                            // 108 (864)
    pub pfnHsSetConstantBuffers: PVOID,                     // 109 (872)
    pub pfnDsSetShaderResources: PVOID,                     // 110 (880)
    pub pfnDsSetShader: PVOID,                              // 111 (888)
    pub pfnDsSetSamplers: PVOID,                            // 112 (896)
    pub pfnDsSetConstantBuffers: PVOID,                     // 113 (904)
    pub pfnCreateHullShader: PVOID,                         // 114 (912)
    pub pfnCreateDomainShader: PVOID,                       // 115 (920)
    pub pfnCheckDeferredContextHandleSizes: PVOID,          // 116 (928)
    pub pfnCalcDeferredContextHandleSize: PVOID,            // 117 (936)
    pub pfnCalcPrivateDeferredContextSize: PVOID,           // 118 (944)
    pub pfnCreateDeferredContext: PVOID,                    // 119 (952)
    pub pfnAbandonCommandList: PVOID,                       // 120 (960)
    pub pfnCalcPrivateCommandListSize: PVOID,               // 121 (968)
    pub pfnCreateCommandList: PVOID,                        // 122 (976)
    pub pfnDestroyCommandList: PVOID,                       // 123 (984)
    pub pfnCalcPrivateTessellationShaderSize: PVOID,        // 124 (992)
    pub pfnPsSetShaderWithIfaces: PVOID,                    // 125 (1000)
    pub pfnVsSetShaderWithIfaces: PVOID,                    // 126 (1008)
    pub pfnGsSetShaderWithIfaces: PVOID,                    // 127 (1016)
    pub pfnHsSetShaderWithIfaces: PVOID,                    // 128 (1024)
    pub pfnDsSetShaderWithIfaces: PVOID,                    // 129 (1032)
    pub pfnCsSetShaderWithIfaces: PVOID,                    // 130 (1040)
    pub pfnCreateComputeShader: PVOID,                      // 131 (1048)
    pub pfnCsSetShader: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HSHADER)>, // 132 (1056)
    pub pfnCsSetShaderResources: PVOID,                     // 133 (1064)
    pub pfnCsSetSamplers: PVOID,                            // 134 (1072)
    pub pfnCsSetConstantBuffers: PVOID,                     // 135 (1080)
    pub pfnCalcPrivateUnorderedAccessViewSize: PVOID,       // 136 (1088)
    pub pfnCreateUnorderedAccessView: PVOID,                // 137 (1096)
    pub pfnDestroyUnorderedAccessView: PVOID,               // 138 (1104)
    pub pfnClearUnorderedAccessViewUint: PVOID,             // 139 (1112)
    pub pfnClearUnorderedAccessViewFloat: PVOID,            // 140 (1120)
    pub pfnCsSetUnorderedAccessViews: PVOID,                // 141 (1128)
    pub pfnDispatch: Option<unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, UINT)>, // 142 (1136)
    pub pfnDispatchIndirect: PVOID,                         // 143 (1144)
    pub pfnSetResourceMinLOD: PVOID,                        // 144 (1152)
    pub pfnCopyStructureCount: PVOID,                       // 145 (1160)
    pub pfnRecycleCommandList: PVOID,                       // 146 (1168)
    pub pfnRecycleCreateCommandList: PVOID,                 // 147 (1176)
    pub pfnRecycleCreateDeferredContext: PVOID,             // 148 (1184)
    pub pfnRecycleDestroyCommandList: PVOID,                // 149 (1192)
}

impl Default for D3D11DDI_DEVICEFUNCS {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// `D3D11_1DDI_DEVICEFUNCS` (155 function pointers = 1240 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D11_1DDI_DEVICEFUNCS {
    pub base: D3D11DDI_DEVICEFUNCS,                      // 0..1200
    pub pfnDiscard: PVOID,                               // 150 (1200)
    pub pfnAssignDebugBinary: PVOID,                     // 151 (1208)
    pub pfnDynamicConstantBufferMapNoOverwrite: PVOID,   // 152 (1216)
    pub pfnCheckDirectFlipSupport: PVOID,                // 153 (1224)
    pub pfnClearView: PVOID,                             // 154 (1232)
}

impl Default for D3D11_1DDI_DEVICEFUNCS {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// `D3DWDDM1_3DDI_DEVICEFUNCS` (164 function pointers = 1312 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DWDDM1_3DDI_DEVICEFUNCS {
    pub base: D3D11_1DDI_DEVICEFUNCS,                    // 0..1240
    pub pfnUpdateTileMappings: PVOID,                    // 155 (1240)
    pub pfnCopyTileMappings: PVOID,                      // 156 (1248)
    pub pfnCopyTiles: PVOID,                             // 157 (1256)
    pub pfnUpdateTiles: PVOID,                           // 158 (1264)
    pub pfnTiledResourceBarrier: PVOID,                  // 159 (1272)
    pub pfnGetMipPacking: PVOID,                         // 160 (1280)
    pub pfnResizeTilePool: PVOID,                        // 161 (1288)
    pub pfnSetMarker: PVOID,                             // 162 (1296)
    pub pfnSetMarkerMode: PVOID,                         // 163 (1304)
}

impl Default for D3DWDDM1_3DDI_DEVICEFUNCS {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// `D3DWDDM2_0DDI_DEVICEFUNCS` (168 function pointers = 1344 bytes for WDDM 2.0 build 9).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DWDDM2_0DDI_DEVICEFUNCS {
    pub base: D3DWDDM1_3DDI_DEVICEFUNCS,                 // 0..1312
    pub pfnSetHardwareProtection: PVOID,                 // 164 (1312)
    pub pfnGetResourceLayout: PVOID,                     // 165 (1320)
    pub pfnRetrieveShaderComment: PVOID,                 // 166 (1328)
    pub pfnSetHardwareProtectionState: PVOID,            // 167 (1336)
}

impl Default for D3DWDDM2_0DDI_DEVICEFUNCS {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// D3DKMT user-mode kernel thunk structures (used by Vulkan ICD & `viogpu-ctl.exe` via `gdi32.dll`).
pub type D3DKMT_HANDLE = u32;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMT_OPENADAPTERFROMLUID {
    pub AdapterLuid: LUID,
    pub hAdapter: D3DKMT_HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMT_CLOSEADAPTER {
    pub hAdapter: D3DKMT_HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DKMT_ESCAPE {
    pub hAdapter: D3DKMT_HANDLE,
    pub hDevice: D3DKMT_HANDLE,
    pub Type: UINT, // 0 = D3DKMT_ESCAPE_DRIVERPRIVATE
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hContext: D3DKMT_HANDLE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMT_ADAPTERINFO {
    pub hAdapter: D3DKMT_HANDLE,
    pub AdapterLuid: LUID,
    pub NumOfSources: UINT,
    pub bPrecisePresentRegionsPreferred: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3DKMT_ENUMADAPTERS2 {
    pub NumAdapters: UINT,
    pub pAdapters: *mut D3DKMT_ADAPTERINFO,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<D3D10DDIARG_OPENADAPTER>() == 40);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, hRTAdapter) == 0);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, hAdapter) == 8);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, Interface) == 16);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, Version) == 20);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, pAdapterCallbacks) == 24);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, pAdapterFuncs_2) == 32);

    assert!(size_of::<D3D10_2DDI_ADAPTERFUNCS>() == 40);
    assert!(size_of::<D3D10_2DDIARG_GETCAPS>() == 32);
    assert!(size_of::<D3D10DDIARG_CALCPRIVATEDEVICESIZE>() == 12);
    assert!(size_of::<DXGI_DDI_BASE_ARGS>() == 16);
    assert!(size_of::<D3D10DDIARG_CREATEDEVICE>() == 88);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, p11DeviceFuncs) == 24);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, hDrvDevice) == 32);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, DXGIBaseDDI) == 40);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, hRTCoreLayer) == 56);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, p11UMCallbacks) == 64);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, Flags) == 72);

    assert!(size_of::<DXGI1_1_DDI_BASE_FUNCTIONS>() == 64);
    assert!(size_of::<DXGI_DDI_ARG_PRESENT>() == 56);
    assert!(size_of::<DXGI_DDI_ARG_BLT>() == 64);
    assert!(size_of::<DXGI_DDI_ARG_QUERYRESOURCERESIDENCY>() == 32);
    assert!(size_of::<DXGI_DDI_PRIMARY_DESC>() == 44);
    assert!(size_of::<D3D10DDI_MIPINFO>() == 24);
    assert!(size_of::<D3D10_DDIARG_SUBRESOURCE_UP>() == 16);
    assert!(size_of::<D3D10DDI_MAPPED_SUBRESOURCE>() == 16);
    assert!(size_of::<D3D10_DDI_BOX>() == 24);
    assert!(size_of::<D3D11DDIARG_CREATERESOURCE>() == 80);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, BindFlags) == 24);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, Format) == 36);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, pPrimaryDesc) == 56);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, ByteStride) == 64);
    assert!(size_of::<D3D10DDIARG_CREATERENDERTARGETVIEW>() == 32);
    assert!(size_of::<D3D11DDIARG_CREATEDEPTHSTENCILVIEW>() == 32);
    assert!(size_of::<D3D11DDIARG_CREATESHADERRESOURCEVIEW>() == 32);
    assert!(size_of::<D3D10DDIARG_INPUT_ELEMENT_DESC>() == 24);
    assert!(size_of::<D3D10DDIARG_CREATEELEMENTLAYOUT>() == 16);

    assert!(size_of::<D3D11DDI_DEVICEFUNCS>() == 1200);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDrawIndexed) == 48);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDraw) == 56);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnSetRenderTargets) == 240);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceCopyRegion) == 304);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceUpdateSubresourceUP) == 312);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnClearRenderTargetView) == 352);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnClearDepthStencilView) == 360);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnFlush) == 384);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceCopy) == 400);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceMap) == 416);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateResource) == 464);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateVertexShader) == 664);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDestroyDevice) == 792);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateHullShader) == 912);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCalcPrivateTessellationShaderSize) == 992);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnPsSetShaderWithIfaces) == 1000);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnVsSetShaderWithIfaces) == 1008);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateComputeShader) == 1048);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCsSetShader) == 1056);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDispatch) == 1136);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnRecycleDestroyCommandList) == 1192);

    assert!(size_of::<D3DDDICB_QUERYADAPTERINFO>() == 16);
    assert!(size_of::<D3DDDI_ADAPTERCALLBACKS>() == 24);
    assert!(size_of::<D3DDDI_DEVICECALLBACKS>() == 520);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnAllocateCb) == 0);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDeallocateCb) == 8);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnPresentCb) == 40);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnRenderCb) == 48);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnLockCb) == 56);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnUnlockCb) == 64);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnEscapeCb) == 72);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnCreateContextCb) == 112);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDestroyContextCb) == 120);
    assert!(size_of::<D3DDDICB_ESCAPE>() == 40);
    assert!(size_of::<D3DDDI_ALLOCATIONINFO>() == 40);
    assert!(size_of::<D3DDDI_ALLOCATIONINFO2>() == 96);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, pPrivateDriverData) == 16);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, Flags) == 32);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, GpuVirtualAddress) == 40);
    assert!(size_of::<D3DDDICB_ALLOCATE>() == 40);
    assert!(offset_of!(D3DDDICB_ALLOCATE, hResource) == 16);
    assert!(offset_of!(D3DDDICB_ALLOCATE, hKMResource) == 24);
    assert!(offset_of!(D3DDDICB_ALLOCATE, NumAllocations) == 28);
    assert!(offset_of!(D3DDDICB_ALLOCATE, pAllocationInfo) == 32);
    assert!(size_of::<D3DDDICB_DEALLOCATE>() == 24);
    assert!(offset_of!(D3DDDICB_DEALLOCATE, HandleList) == 16);
    assert!(size_of::<D3DDDI_OPENALLOCATIONINFO>() == 24);
    assert!(size_of::<D3D10DDIARG_OPENRESOURCE>() == 40);
    assert!(offset_of!(D3D10DDIARG_OPENRESOURCE, pOpenAllocationInfo) == 8);
    assert!(offset_of!(D3D10DDIARG_OPENRESOURCE, hKMResource) == 16);
    assert!(size_of::<D3DDDICB_CREATECONTEXT>() == 96);
    assert!(offset_of!(D3DDDICB_CREATECONTEXT, hContext) == 32);
    assert!(offset_of!(D3DDDICB_CREATECONTEXT, CommandBuffer) == 88);
    assert!(size_of::<D3DDDICB_DESTROYCONTEXT>() == 8);
    assert!(size_of::<DXGI_DDI_ARG_RESOLVESHAREDRESOURCE>() == 16);
    assert!(size_of::<DXGIDDICB_PRESENT>() == 592);
    assert!(offset_of!(DXGIDDICB_PRESENT, pDXGIContext) == 8);
    assert!(offset_of!(DXGIDDICB_PRESENT, hContext) == 16);
    assert!(offset_of!(DXGIDDICB_PRESENT, BroadcastContextCount) == 24);
    assert!(offset_of!(DXGIDDICB_PRESENT, BroadcastContext) == 32);
    assert!(size_of::<DXGI_DDI_BASE_CALLBACKS>() == 40);

    // D3D11.1 / WDDM 1.3 / WDDM 2.0 / DXGI 1.2-1.4 ABI layout assertions
    assert!(size_of::<D3D11_1DDI_DEVICEFUNCS>() == 1240);
    assert!(offset_of!(D3D11_1DDI_DEVICEFUNCS, pfnDiscard) == 1200);
    assert!(offset_of!(D3D11_1DDI_DEVICEFUNCS, pfnCheckDirectFlipSupport) == 1224);
    assert!(offset_of!(D3D11_1DDI_DEVICEFUNCS, pfnClearView) == 1232);
    assert!(size_of::<D3DWDDM1_3DDI_DEVICEFUNCS>() == 1312);
    assert!(offset_of!(D3DWDDM1_3DDI_DEVICEFUNCS, pfnSetMarker) == 1296);
    assert!(offset_of!(D3DWDDM1_3DDI_DEVICEFUNCS, pfnSetMarkerMode) == 1304);
    assert!(size_of::<D3DWDDM2_0DDI_DEVICEFUNCS>() == 1344);
    assert!(offset_of!(D3DWDDM2_0DDI_DEVICEFUNCS, pfnSetHardwareProtection) == 1312);
    assert!(offset_of!(D3DWDDM2_0DDI_DEVICEFUNCS, pfnGetResourceLayout) == 1320);
    assert!(offset_of!(D3DWDDM2_0DDI_DEVICEFUNCS, pfnSetHardwareProtectionState) == 1336);

    assert!(size_of::<D3D11_1DDI_D3D11_OPTIONS_DATA>() == 8);
    assert!(size_of::<D3D11_1DDI_ARCHITECTURE_INFO_DATA>() == 4);
    assert!(size_of::<D3D11_DDI_SHADER_MIN_PRECISION_SUPPORT_DATA>() == 8);
    assert!(size_of::<D3DWDDM1_3DDI_D3D11_OPTIONS_DATA1>() == 4);
    assert!(size_of::<D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS>() == 8);
    assert!(size_of::<D3DWDDM2_0DDI_TEXTURE_LAYOUT_CAPS>() == 12);
    assert!(size_of::<D3DWDDM2_0DDI_D3D11_OPTIONS2_DATA>() == 4);
    assert!(size_of::<D3DWDDM2_0DDI_D3D11_OPTIONS3_DATA>() == 4);
    assert!(size_of::<D3DWDDM2_0DDI_GPUVA_CAPS_DATA>() == 4);

    assert!(size_of::<D3D10_1_DDI_BLEND_DESC>() == 264);
    assert!(size_of::<D3D11_1_DDI_BLEND_DESC>() == 328);
    assert!(size_of::<D3D10_DDI_RASTERIZER_DESC>() == 40);
    assert!(size_of::<D3D11_1_DDI_RASTERIZER_DESC>() == 44);
    assert!(size_of::<D3DWDDM2_0DDI_RASTERIZER_DESC>() == 48);
    assert!(size_of::<D3D10_DDI_DEPTH_STENCIL_DESC>() == 60);
    assert!(size_of::<D3D10_DDI_SAMPLER_DESC>() == 52);
    assert!(size_of::<D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW>() == 32);
    assert!(size_of::<D3DWDDM2_0DDIARG_CREATESHADERRESOURCEVIEW>() == 40);
    assert!(size_of::<D3DWDDM2_0DDIARG_CREATEUNORDEREDACCESSVIEW>() == 32);
    assert!(size_of::<D3DWDDM2_0DDIARG_CREATEQUERY>() == 12);
    assert!(size_of::<D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT>() == 32);

    assert!(size_of::<DXGI1_2_DDI_BASE_FUNCTIONS>() == 120);
    assert!(size_of::<DXGI1_3_DDI_BASE_FUNCTIONS>() == 144);
    assert!(offset_of!(DXGI1_3_DDI_BASE_FUNCTIONS, pfnPresent1) == 128);
    assert!(size_of::<DXGI1_4_DDI_BASE_FUNCTIONS>() == 168);
    assert!(offset_of!(DXGI1_4_DDI_BASE_FUNCTIONS, pfnTrimResidencySet) == 144);
    assert!(offset_of!(DXGI1_4_DDI_BASE_FUNCTIONS, pfnPresentMultiplaneOverlay1) == 160);
    assert!(size_of::<DXGI_DDI_ARG_BLT1>() == 80);
    assert!(size_of::<DXGI_DDI_ARG_OFFERRESOURCES>() == 24);
    assert!(size_of::<DXGI_DDI_ARG_RECLAIMRESOURCES>() == 32);
    assert!(size_of::<DXGI_DDI_ARG_PRESENTSURFACE>() == 16);
    assert!(size_of::<DXGI_DDI_ARG_PRESENT1>() == 80);
    assert!(offset_of!(DXGI_DDI_ARG_PRESENT1, pDXGIContext) == 40);
    assert!(offset_of!(DXGI_DDI_ARG_PRESENT1, BackBufferMultiplicity) == 76);
    assert!(size_of::<DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT>() == 24);
    assert!(size_of::<DXGI_DDI_ARG_TRIMRESIDENCYSET>() == 24);
    assert!(size_of::<DXGI_DDI_ARG_GETMULTIPLANEOVERLAYCAPS>() == 24);
    assert!(size_of::<DXGI_DDI_ARG_GETMULTIPLANEOVERLAYGROUPCAPS>() == 40);
    assert!(size_of::<DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYSUPPORT>() == 32);
    assert!(size_of::<DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT>() == 24);

    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnOfferAllocationsCb) == 176);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnReclaimAllocationsCb) == 184);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnMakeResidentCb) == 232);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnEvictCb) == 240);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnWaitForSynchronizationObjectFromGpuCb) == 264);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnCreatePagingQueueCb) == 280);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDestroyPagingQueueCb) == 288);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnLock2Cb) == 296);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnUnlock2Cb) == 304);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnMapGpuVirtualAddressCb) == 328);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnFreeGpuVirtualAddressCb) == 336);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnCreateContextVirtualCb) == 352);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnSubmitCommandCb) == 360);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDeallocate2Cb) == 368);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnReclaimAllocations2Cb) == 384);

    assert!(size_of::<D3DDDICB_OFFERALLOCATIONS>() == 24);
    assert!(size_of::<D3DDDICB_RECLAIMALLOCATIONS>() == 32);
    assert!(size_of::<D3DDDICB_RECLAIMALLOCATIONS2>() == 40);
    assert!(size_of::<D3DDDI_MAKERESIDENT>() == 48);
    assert!(size_of::<D3DDDICB_EVICT>() == 32);
    assert!(size_of::<D3DDDICB_CREATEPAGINGQUEUE>() == 32);
    assert!(size_of::<D3DDDI_DESTROYPAGINGQUEUE>() == 4);
    assert!(size_of::<D3DDDICB_LOCK2>() == 16);
    assert!(size_of::<D3DDDICB_UNLOCK2>() == 4);
    assert!(size_of::<D3DDDI_MAPGPUVIRTUALADDRESS>() == 104);
    assert!(size_of::<D3DDDICB_FREEGPUVIRTUALADDRESS>() == 16);
    assert!(size_of::<D3DDDICB_CREATECONTEXTVIRTUAL>() == 40);
    assert!(size_of::<D3DDDICB_SUBMITCOMMAND>() == 704);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, BroadcastContext) == 24);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, pPrivateDriverData) == 536);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, PrivateDriverDataSize) == 544);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, WrittenPrimaries) == 552);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, HistoryBufferArray) == 688);
    assert!(size_of::<D3DDDICB_DEALLOCATE2>() == 32);
    assert!(size_of::<D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU>() == 88);
    assert!(offset_of!(D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU, ObjectHandleArray) == 16);
    assert!(offset_of!(D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU, u) == 24);
};

#[cfg(target_pointer_width = "32")]
const _: () = {
    assert!(size_of::<D3D10DDIARG_OPENADAPTER>() == 24);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, pAdapterCallbacks) == 16);
    assert!(offset_of!(D3D10DDIARG_OPENADAPTER, pAdapterFuncs_2) == 20);
    assert!(size_of::<D3D10_2DDI_ADAPTERFUNCS>() == 20);
    assert!(size_of::<D3D10_2DDIARG_GETCAPS>() == 16);
    assert!(size_of::<D3D10DDIARG_CALCPRIVATEDEVICESIZE>() == 12);
    assert!(size_of::<D3D10DDIARG_CREATEDEVICE>() == 48);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, p11DeviceFuncs) == 16);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, hDrvDevice) == 20);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, DXGIBaseDDI) == 24);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, hRTCoreLayer) == 32);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, p11UMCallbacks) == 36);
    assert!(offset_of!(D3D10DDIARG_CREATEDEVICE, Flags) == 40);
    assert!(size_of::<DXGI_DDI_BASE_ARGS>() == 8);
    assert!(size_of::<DXGI1_1_DDI_BASE_FUNCTIONS>() == 32);
    assert!(size_of::<DXGI_DDI_ARG_PRESENT>() == 32);
    assert!(size_of::<DXGI_DDI_ARG_BLT>() == 44);
    assert!(size_of::<DXGI_DDI_ARG_QUERYRESOURCERESIDENCY>() == 16);
    assert!(size_of::<DXGI_DDI_PRIMARY_DESC>() == 44);
    assert!(size_of::<D3D10DDI_MIPINFO>() == 24);
    assert!(size_of::<D3D10_DDIARG_SUBRESOURCE_UP>() == 12);
    assert!(size_of::<D3D10DDI_MAPPED_SUBRESOURCE>() == 12);
    assert!(size_of::<D3D10_DDI_BOX>() == 24);
    assert!(size_of::<D3D11DDIARG_CREATERESOURCE>() == 64);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, BindFlags) == 16);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, Format) == 28);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, pPrimaryDesc) == 48);
    assert!(offset_of!(D3D11DDIARG_CREATERESOURCE, ByteStride) == 52);
    assert!(size_of::<D3D10DDIARG_CREATERENDERTARGETVIEW>() == 24);
    assert!(size_of::<D3D11DDIARG_CREATEDEPTHSTENCILVIEW>() == 28);
    assert!(size_of::<D3D11DDIARG_CREATESHADERRESOURCEVIEW>() == 28);
    assert!(size_of::<D3D10DDIARG_INPUT_ELEMENT_DESC>() == 24);
    assert!(size_of::<D3D10DDIARG_CREATEELEMENTLAYOUT>() == 8);
    assert!(size_of::<D3D11DDI_DEVICEFUNCS>() == 600);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDrawIndexed) == 24);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDraw) == 28);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnSetRenderTargets) == 120);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceCopyRegion) == 152);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceUpdateSubresourceUP) == 156);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnClearRenderTargetView) == 176);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnFlush) == 192);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceCopy) == 200);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnResourceMap) == 208);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateResource) == 232);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateVertexShader) == 332);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDestroyDevice) == 396);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateHullShader) == 456);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCalcPrivateTessellationShaderSize) == 496);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnPsSetShaderWithIfaces) == 500);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnVsSetShaderWithIfaces) == 504);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCreateComputeShader) == 524);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnCsSetShader) == 528);
    assert!(offset_of!(D3D11DDI_DEVICEFUNCS, pfnDispatch) == 568);
    assert!(size_of::<D3DDDICB_QUERYADAPTERINFO>() == 8);
    assert!(size_of::<D3DDDI_ADAPTERCALLBACKS>() == 12);
    assert!(size_of::<D3DDDI_DEVICECALLBACKS>() == 260);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnAllocateCb) == 0);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDeallocateCb) == 4);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnPresentCb) == 20);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnRenderCb) == 24);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnLockCb) == 28);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnUnlockCb) == 32);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnEscapeCb) == 36);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnCreateContextCb) == 56);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDestroyContextCb) == 60);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnOfferAllocationsCb) == 88);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnMakeResidentCb) == 116);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnWaitForSynchronizationObjectFromGpuCb) == 132);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnLock2Cb) == 148);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnMapGpuVirtualAddressCb) == 164);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnSubmitCommandCb) == 180);
    assert!(offset_of!(D3DDDI_DEVICECALLBACKS, pfnDeallocate2Cb) == 184);
    assert!(size_of::<D3DDDICB_ESCAPE>() == 20);
    assert!(size_of::<D3DDDI_ALLOCATIONINFO>() == 24);
    assert!(size_of::<D3DDDI_ALLOCATIONINFO2>() == 56);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, pPrivateDriverData) == 8);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, Flags) == 20);
    assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, GpuVirtualAddress) == 24);
    assert!(size_of::<D3DDDICB_ALLOCATE>() == 24);
    assert!(offset_of!(D3DDDICB_ALLOCATE, hResource) == 8);
    assert!(offset_of!(D3DDDICB_ALLOCATE, hKMResource) == 12);
    assert!(offset_of!(D3DDDICB_ALLOCATE, NumAllocations) == 16);
    assert!(offset_of!(D3DDDICB_ALLOCATE, pAllocationInfo) == 20);
    assert!(size_of::<D3DDDICB_DEALLOCATE>() == 12);
    assert!(offset_of!(D3DDDICB_DEALLOCATE, HandleList) == 8);
    assert!(size_of::<D3DDDI_OPENALLOCATIONINFO>() == 12);
    assert!(size_of::<D3D10DDIARG_OPENRESOURCE>() == 20);
    assert!(offset_of!(D3D10DDIARG_OPENRESOURCE, pOpenAllocationInfo) == 4);
    assert!(offset_of!(D3D10DDIARG_OPENRESOURCE, hKMResource) == 8);
    assert!(size_of::<D3DDDICB_CREATECONTEXT>() == 56);
    assert!(offset_of!(D3DDDICB_CREATECONTEXT, hContext) == 20);
    assert!(offset_of!(D3DDDICB_CREATECONTEXT, CommandBuffer) == 48);
    assert!(size_of::<D3DDDICB_DESTROYCONTEXT>() == 4);
    assert!(size_of::<DXGI_DDI_ARG_RESOLVESHAREDRESOURCE>() == 8);
    assert!(size_of::<DXGIDDICB_PRESENT>() == 304);
    assert!(offset_of!(DXGIDDICB_PRESENT, pDXGIContext) == 8);
    assert!(offset_of!(DXGIDDICB_PRESENT, hContext) == 12);
    assert!(offset_of!(DXGIDDICB_PRESENT, BroadcastContextCount) == 16);
    assert!(offset_of!(DXGIDDICB_PRESENT, BroadcastContext) == 20);
    assert!(size_of::<DXGI_DDI_BASE_CALLBACKS>() == 20);
    assert!(size_of::<D3D11_1DDI_DEVICEFUNCS>() == 620);
    assert!(offset_of!(D3D11_1DDI_DEVICEFUNCS, pfnDiscard) == 600);
    assert!(offset_of!(D3D11_1DDI_DEVICEFUNCS, pfnClearView) == 616);
    assert!(size_of::<D3DWDDM1_3DDI_DEVICEFUNCS>() == 656);
    assert!(offset_of!(D3DWDDM1_3DDI_DEVICEFUNCS, pfnSetMarker) == 648);
    assert!(size_of::<D3DWDDM2_0DDI_DEVICEFUNCS>() == 672);
    assert!(offset_of!(D3DWDDM2_0DDI_DEVICEFUNCS, pfnSetHardwareProtection) == 656);
    assert!(offset_of!(D3DWDDM2_0DDI_DEVICEFUNCS, pfnGetResourceLayout) == 660);
    assert!(size_of::<DXGI1_2_DDI_BASE_FUNCTIONS>() == 60);
    assert!(size_of::<DXGI1_3_DDI_BASE_FUNCTIONS>() == 72);
    assert!(offset_of!(DXGI1_3_DDI_BASE_FUNCTIONS, pfnPresent1) == 64);
    assert!(size_of::<DXGI1_4_DDI_BASE_FUNCTIONS>() == 84);
    assert!(offset_of!(DXGI1_4_DDI_BASE_FUNCTIONS, pfnTrimResidencySet) == 72);
    assert!(size_of::<DXGI_DDI_ARG_BLT1>() == 60);
    assert!(size_of::<DXGI_DDI_ARG_OFFERRESOURCES>() == 16);
    assert!(size_of::<DXGI_DDI_ARG_RECLAIMRESOURCES>() == 16);
    assert!(size_of::<DXGI_DDI_ARG_PRESENTSURFACE>() == 8);
    assert!(size_of::<DXGI_DDI_ARG_PRESENT1>() == 48);
    assert!(offset_of!(DXGI_DDI_ARG_PRESENT1, pDXGIContext) == 20);
    assert!(offset_of!(DXGI_DDI_ARG_PRESENT1, BackBufferMultiplicity) == 44);
    assert!(size_of::<D3DDDICB_OFFERALLOCATIONS>() == 16);
    assert!(size_of::<D3DDDICB_RECLAIMALLOCATIONS>() == 16);
    assert!(size_of::<D3DDDICB_RECLAIMALLOCATIONS2>() == 32);
    assert!(size_of::<D3DDDI_MAKERESIDENT>() == 40);
    assert!(size_of::<D3DDDICB_EVICT>() == 24);
    assert!(size_of::<D3DDDICB_CREATEPAGINGQUEUE>() == 20);
    assert!(size_of::<D3DDDI_DESTROYPAGINGQUEUE>() == 4);
    assert!(size_of::<D3DDDICB_LOCK2>() == 12);
    assert!(size_of::<D3DDDICB_UNLOCK2>() == 4);
    assert!(size_of::<D3DDDI_MAPGPUVIRTUALADDRESS>() == 104);
    assert!(size_of::<D3DDDICB_FREEGPUVIRTUALADDRESS>() == 16);
    assert!(size_of::<D3DDDICB_CREATECONTEXTVIRTUAL>() == 24);
    assert!(size_of::<D3DDDICB_SUBMITCOMMAND>() == 416);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, BroadcastContext) == 20);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, pPrivateDriverData) == 276);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, PrivateDriverDataSize) == 280);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, WrittenPrimaries) == 288);
    assert!(offset_of!(D3DDDICB_SUBMITCOMMAND, HistoryBufferArray) == 404);
    assert!(size_of::<D3DDDICB_DEALLOCATE2>() == 16);
    assert!(size_of::<D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU>() == 80);
    assert!(offset_of!(D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU, ObjectHandleArray) == 8);
    assert!(offset_of!(D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU, u) == 16);
};
