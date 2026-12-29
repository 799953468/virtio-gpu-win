//! WDDM D3D10.2 / D3D11 User-Mode Display Driver (UMD) & D3DKMT FFI bindings.
//!
//! Structure sizes and offsets are verified against Microsoft WDK 10.0.26100 (`d3d10umddi.h`, `d3dumddi.h`, & `dxgiddi.h`).

use core::mem::{offset_of, size_of};
use crate::nt::*;

pub const D3D11_0_DDI_INTERFACE_VERSION: u32 = 0x000B_000A;
pub const D3D11_0_DDI_BUILD_VERSION: u32 = 2;
pub const D3D11_1_DDI_INTERFACE_VERSION: u32 = 0x000B_000F;
pub const D3DWDDM2_0_DDI_INTERFACE_VERSION: u32 = 0x000B_0020;

/// Combined 64-bit supported DDI version entry returned by `pfnGetSupportedVersions`
/// (`((((UINT64)D3D11_0_DDI_INTERFACE_VERSION) << 32) | (((UINT64)D3D11_0_DDI_BUILD_VERSION) << 16))`).
pub const D3D11_0_DDI_SUPPORTED: u64 = ((D3D11_0_DDI_INTERFACE_VERSION as u64) << 32)
    | ((D3D11_0_DDI_BUILD_VERSION as u64) << 16);

// `D3D10_2DDICAPS_TYPE` values
pub const D3D11DDICAPS_THREADING: u32 = 128;
pub const D3D11DDICAPS_SHADER: u32 = 129;
pub const D3D11DDICAPS_3DPIPELINESUPPORT: u32 = 130;

// `D3D11DDI_SHADER_CAPS` bits
pub const D3D11DDICAPS_SHADER_DOUBLES: u32 = 0x1;
pub const D3D11DDICAPS_SHADER_COMPUTE_PLUS_RAW_AND_STRUCTURED_BUFFERS_IN_SHADER_4_X: u32 = 0x2;

// `D3D11DDI_3DPIPELINELEVEL` bitmasks
pub const D3D11DDI_3DPIPELINELEVEL_10_0_BIT: u32 = 1 << 0;
pub const D3D11DDI_3DPIPELINELEVEL_10_1_BIT: u32 = 1 << 1;
pub const D3D11DDI_3DPIPELINELEVEL_11_0_BIT: u32 = 1 << 2;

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

// `D3D10_DDI_RESOURCE_MISC_FLAG` values (from `d3d10umddi.h`)
pub const D3D10_DDI_RESOURCE_MISC_SHARED: u32 = 0x0000_0002;
pub const D3D10_DDI_RESOURCE_MISC_DISCARD_ON_PRESENT: u32 = 0x0000_0008;
pub const D3D11_DDI_RESOURCE_MISC_SHARED_KEYEDMUTEX: u32 = 0x0000_0100;
pub const D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE: u32 = 0x0000_0200;
pub const D3D10_DDI_RESOURCE_MISC_REMOTE: u32 = 0x0000_0400;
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
pub const D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER: u32 = 0x0000_0100;
pub const D3D11_1DDI_FORMAT_SUPPORT_BUFFER: u32 = 0x0000_0400;
pub const D3D11_1DDI_FORMAT_SUPPORT_DISPLAY: u32 = 0x0020_0000;
pub const D3D10_DDI_FORMAT_SUPPORT_NOT_SUPPORTED: u32 = 0x8000_0000;

// `DXGI_DDI_PRIMARY_DRIVER_FLAG_*`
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
    pub pfnRotateResourceIdentities: Option<unsafe extern "system" fn(PVOID) -> HRESULT>,
    pub pfnBlt: Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_BLT) -> HRESULT>,
    pub pfnResolveSharedResource:
        Option<unsafe extern "system" fn(*mut DXGI_DDI_ARG_RESOLVESHAREDRESOURCE) -> HRESULT>,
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

/// `D3DDDI_DEVICECALLBACKS` (520 bytes, exposing the key kernel-thunk callback slots).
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
    pub ReservedRest: [PVOID; 49],                                              // 128..520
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
};
