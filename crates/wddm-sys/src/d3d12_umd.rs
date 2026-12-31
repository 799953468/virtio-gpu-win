//! Windows WDDM 2.0 Direct3D 12 User-Mode Display Driver (`OpenAdapter12`) FFI types.
//!
//! Targets `D3D12DDI_SUPPORTED_0003` (`0x000C0002_00080000`, WDDM 2.0 R0), verified
//! byte-for-byte against Microsoft WDK `10.0.26100.0` `um\d3d12umddi.h` via
//! `tools/verify-wddm-abi/verify_d3d12_abi.c`.

use crate::nt::{
    BOOL, D3DDDI_VIDEO_PRESENT_SOURCE_ID, HANDLE, HRESULT, LONG, PVOID, RECT, SIZE_T, UINT, UINT16,
};
use crate::umd::{
    D3D10DDI_HADAPTER, D3D10DDI_HBLENDSTATE, D3D10DDI_HDEPTHSTENCILSTATE, D3D10DDI_HDEVICE,
    D3D10DDI_HELEMENTLAYOUT, D3D10DDI_HRASTERIZERSTATE, D3D10DDI_HRESOURCE, D3D10DDI_HRTADAPTER,
    D3D10DDI_HRTDEVICE, D3D10DDI_HRTRESOURCE, D3D10DDI_HSHADER, D3DDDICB_CREATECONTEXTVIRTUAL,
    D3DDDICB_CREATEPAGINGQUEUE, D3DDDICB_EVICT, D3DDDI_ADAPTERCALLBACKS, D3DDDI_DESTROYPAGINGQUEUE,
    D3DDDI_DEVICECALLBACKS, D3DDDI_MAKERESIDENT, D3DDDI_OPENALLOCATIONINFO, D3DKMT_HANDLE,
    DXGI_SAMPLE_DESC,
};

type INT = i32;
type UINT8 = u8;

// ---------------------------------------------------------------------------
// Version Constants
// ---------------------------------------------------------------------------

pub const D3D12DDI_MAJOR_VERSION: u32 = 12;
pub const D3D12DDI_MINOR_VERSION: u32 = 2;
pub const D3D12DDI_INTERFACE_VERSION: u32 =
    (D3D12DDI_MAJOR_VERSION << 16) | D3D12DDI_MINOR_VERSION;
pub const D3D12DDI_BUILD_VERSION: u32 = 8;
pub const D3D12DDI_SUPPORTED_0003: u64 =
    ((D3D12DDI_INTERFACE_VERSION as u64) << 32) | ((D3D12DDI_BUILD_VERSION as u64) << 16);

pub type D3D12DDI_GPU_VIRTUAL_ADDRESS = u64;
pub type D3D12DDI_HKMRESOURCE = UINT;

// Aliased D3D10/D3D12 opaque handles
pub type D3D12DDI_HSHADER = D3D10DDI_HSHADER;
pub type D3D12DDI_HDEVICE = D3D10DDI_HDEVICE;
pub type D3D12DDI_HRESOURCE = D3D10DDI_HRESOURCE;
pub type D3D12DDI_HBLENDSTATE = D3D10DDI_HBLENDSTATE;
pub type D3D12DDI_HRASTERIZERSTATE = D3D10DDI_HRASTERIZERSTATE;
pub type D3D12DDI_HDEPTHSTENCILSTATE = D3D10DDI_HDEPTHSTENCILSTATE;
pub type D3D12DDI_HELEMENTLAYOUT = D3D10DDI_HELEMENTLAYOUT;
pub type D3D12DDI_HADAPTER = D3D10DDI_HADAPTER;
pub type D3D12DDI_HRTRESOURCE = D3D10DDI_HRTRESOURCE;
pub type D3D12DDI_HRTDEVICE = D3D10DDI_HRTDEVICE;
pub type D3D12DDI_HRTADAPTER = D3D10DDI_HRTADAPTER;

macro_rules! d3d12_hrt_handle {
    ($name:ident) => {
        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name {
            pub handle: PVOID,
        }
        impl Default for $name {
            fn default() -> Self {
                Self {
                    handle: core::ptr::null_mut(),
                }
            }
        }
    };
}

macro_rules! d3d12_drv_handle {
    ($name:ident) => {
        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name {
            pub pDrvPrivate: PVOID,
        }
        impl Default for $name {
            fn default() -> Self {
                Self {
                    pDrvPrivate: core::ptr::null_mut(),
                }
            }
        }
    };
}

d3d12_hrt_handle!(D3D12DDI_HRTCOMMANDLIST);
d3d12_hrt_handle!(D3D12DDI_HRTTABLE);
d3d12_hrt_handle!(D3D12DDI_HRTCOMMANDQUEUE);
d3d12_hrt_handle!(D3D12DDI_HRTPAGINGQUEUE);
d3d12_hrt_handle!(D3D12DDI_HRTPIPELINESTATE);

d3d12_drv_handle!(D3D12DDI_HCOMMANDQUEUE);
d3d12_drv_handle!(D3D12DDI_HCOMMANDALLOCATOR);
d3d12_drv_handle!(D3D12DDI_HPIPELINESTATE);
d3d12_drv_handle!(D3D12DDI_HCOMMANDLIST);
d3d12_drv_handle!(D3D12DDI_HFENCE);
d3d12_drv_handle!(D3D12DDI_HDESCRIPTORHEAP);
d3d12_drv_handle!(D3D12DDI_HQUERYHEAP);
d3d12_drv_handle!(D3D12DDI_HCOMMANDSIGNATURE);
d3d12_drv_handle!(D3D12DDI_HHEAP);
d3d12_drv_handle!(D3D12DDI_HROOTSIGNATURE);

// ---------------------------------------------------------------------------
// Table & Caps Constants
// ---------------------------------------------------------------------------

pub const D3D12DDI_TABLE_TYPE_DEVICE_CORE: UINT = 0;
pub const D3D12DDI_TABLE_TYPE_COMMAND_LIST_3D: UINT = 1;
pub const D3D12DDI_TABLE_TYPE_COMMAND_QUEUE_3D: UINT = 2;
pub const D3D12DDI_TABLE_TYPE_DXGI: UINT = 3;

pub const D3D12DDICAPS_TYPE_TEXTURE_LAYOUT: UINT = 1000;
pub const D3D12DDICAPS_TYPE_SWIZZLE_PATTERN: UINT = 1001;
pub const D3D12DDICAPS_TYPE_MEMORY_ARCHITECTURE: UINT = 1002;
pub const D3D12DDICAPS_TYPE_TEXTURE_LAYOUT_SETS: UINT = 1003;
pub const D3D12DDICAPS_TYPE_SHADER: UINT = 1004;
pub const D3D12DDICAPS_TYPE_ARCHITECTURE_INFO: UINT = 1005;
pub const D3D12DDICAPS_TYPE_D3D12_OPTIONS: UINT = 1006;
pub const D3D12DDICAPS_TYPE_3DPIPELINESUPPORT: UINT = 1007;
pub const D3D12DDICAPS_TYPE_GPUVA_CAPS: UINT = 1009;
pub const D3D12DDICAPS_TYPE_TEXTURE_LAYOUT1: UINT = 1010;

pub const D3D12DDI_3DPIPELINELEVEL_11_0: UINT = 10;
pub const D3D12DDI_3DPIPELINELEVEL_11_1: UINT = 11;
pub const D3D12DDI_3DPIPELINELEVEL_12_0: UINT = 12;
pub const D3D12DDI_3DPIPELINELEVEL_12_1: UINT = 13;

pub const D3D12DDI_RESOURCE_BINDING_TIER_1: UINT = 1;
pub const D3D12DDI_RESOURCE_BINDING_TIER_2: UINT = 2;
pub const D3D12DDI_RESOURCE_BINDING_TIER_3: UINT = 3;

pub const D3D12DDI_RESOURCE_HEAP_TIER_1: UINT = 1;
pub const D3D12DDI_RESOURCE_HEAP_TIER_2: UINT = 2;

pub const D3D12DDI_TL_UNDEFINED: UINT = 0;
pub const D3D12DDI_TL_ROW_MAJOR: UINT = 1;
pub const D3D12DDI_TL_64KB_TILE_UNDEFINED_SWIZZLE: UINT = 2;
pub const D3D12DDI_TL_64KB_TILE_STANDARD_SWIZZLE: UINT = 3;

pub const D3D12DDI_ROW_MAJOR_LAYOUT_FLAG_NONE: UINT = 0x0;
pub const D3D12DDI_ROW_MAJOR_LAYOUT_FLAG_FLEXIBLE_DEPTH_PITCH: UINT = 0x1;

pub const D3D12DDI_FORMAT_SUPPORT_SHADER_SAMPLE: UINT = 0x0000_0001;
pub const D3D12DDI_FORMAT_SUPPORT_RENDERTARGET: UINT = 0x0000_0002;
pub const D3D12DDI_FORMAT_SUPPORT_BLENDABLE: UINT = 0x0000_0004;
pub const D3D12DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET: UINT = 0x0000_0008;
pub const D3D12DDI_FORMAT_SUPPORT_MULTISAMPLE_LOAD: UINT = 0x0000_0010;
pub const D3D12DDI_FORMAT_SUPPORT_VERTEX_BUFFER: UINT = 0x0000_0100;
pub const D3D12DDI_FORMAT_SUPPORT_UAV_WRITES: UINT = 0x0000_0200;
pub const D3D12DDI_FORMAT_SUPPORT_BUFFER: UINT = 0x0000_0400;
pub const D3D12DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP: UINT = 0x0000_2000;
pub const D3D12DDI_FORMAT_SUPPORT_SHADER_GATHER: UINT = 0x0000_4000;
pub const D3D12DDI_FORMAT_SUPPORT_UAV_READS: UINT = 0x0002_0000;
pub const D3D12DDI_FORMAT_SUPPORT_DISPLAY: UINT = 0x0020_0000;

pub const D3D12DDI_MULTISAMPLE_QUALITY_LEVEL_FLAG_NONE: UINT = 0;
pub const D3D12DDI_MULTISAMPLE_QUALITY_LEVEL_FLAG_TILED_RESOURCE: UINT = 0x1;

pub const D3D12DDI_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV: UINT = 0;
pub const D3D12DDI_DESCRIPTOR_HEAP_TYPE_SAMPLER: UINT = 1;
pub const D3D12DDI_DESCRIPTOR_HEAP_TYPE_RTV: UINT = 2;
pub const D3D12DDI_DESCRIPTOR_HEAP_TYPE_DSV: UINT = 3;

pub const D3D12DDI_RD_BUFFER: UINT = 1;
pub const D3D12DDI_RD_TEXTURE1D: UINT = 2;
pub const D3D12DDI_RD_TEXTURE2D: UINT = 3;
pub const D3D12DDI_RD_TEXTURE3D: UINT = 4;
pub const D3D12DDI_RD_TEXTURECUBE: UINT = 5;

pub const D3D12DDI_RT_BUFFER: UINT = 1;
pub const D3D12DDI_RT_TEXTURE1D: UINT = 2;
pub const D3D12DDI_RT_TEXTURE2D: UINT = 3;
pub const D3D12DDI_RT_TEXTURE3D: UINT = 4;

pub const D3D12DDI_MEMORY_POOL_L0: UINT = 0;
pub const D3D12DDI_MEMORY_POOL_L1: UINT = 1;

pub const D3D12DDI_CPU_PAGE_PROPERTY_NOT_AVAILABLE: UINT = 0;
pub const D3D12DDI_CPU_PAGE_PROPERTY_WRITE_COMBINE: UINT = 1;
pub const D3D12DDI_CPU_PAGE_PROPERTY_WRITE_BACK: UINT = 2;

pub const D3D12DDI_HEAP_FLAG_PRIMARY: UINT = 0x10;
pub const D3D12DDI_RESOURCE_FLAG_0003_RENDER_TARGET: UINT = 0x1;
pub const D3D12DDI_RESOURCE_FLAG_0003_DEPTH_STENCIL: UINT = 0x2;
pub const D3D12DDI_RESOURCE_FLAG_0003_CROSS_ADAPTER: UINT = 0x4;
pub const D3D12DDI_RESOURCE_FLAG_0003_SIMULTANEOUS_ACCESS: UINT = 0x8;
pub const D3D12DDI_RESOURCE_FLAG_0003_SHADER_RESOURCE: UINT = 0x10;

pub const D3D12DDI_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE: UINT = 0;
pub const D3D12DDI_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS: UINT = 1;
pub const D3D12DDI_ROOT_PARAMETER_TYPE_CBV: UINT = 2;
pub const D3D12DDI_ROOT_PARAMETER_TYPE_SRV: UINT = 3;
pub const D3D12DDI_ROOT_PARAMETER_TYPE_UAV: UINT = 4;

pub const D3D12DDI_DESCRIPTOR_RANGE_TYPE_SRV: UINT = 0;
pub const D3D12DDI_DESCRIPTOR_RANGE_TYPE_UAV: UINT = 1;
pub const D3D12DDI_DESCRIPTOR_RANGE_TYPE_CBV: UINT = 2;
pub const D3D12DDI_DESCRIPTOR_RANGE_TYPE_SAMPLER: UINT = 3;

pub const D3D12DDI_DESCRIPTOR_RANGE_OFFSET_APPEND: UINT = 0xFFFF_FFFF;

pub const D3D12DDI_SHADER_VISIBILITY_ALL: UINT = 0;
pub const D3D12DDI_SHADER_VISIBILITY_VERTEX: UINT = 1;
pub const D3D12DDI_SHADER_VISIBILITY_HULL: UINT = 2;
pub const D3D12DDI_SHADER_VISIBILITY_DOMAIN: UINT = 3;
pub const D3D12DDI_SHADER_VISIBILITY_GEOMETRY: UINT = 4;
pub const D3D12DDI_SHADER_VISIBILITY_PIXEL: UINT = 5;

pub const D3D12DDI_RL_UNDEFINED: UINT = 0;
pub const D3D12DDI_RL_PLACED_PHYSICAL_SUBRESOURCE_PITCHED: UINT = 1;
pub const D3D12DDI_RL_PLACED_VIRTUAL_SUBRESOURCE_PITCHED: UINT = 2;
pub const D3D12DDI_RL_SELECT_SUBRESOURCE: UINT = 0x40;

pub const D3D12DDI_RESOURCE_BARRIER_TYPE_TRANSITION: UINT = 0;
pub const D3D12DDI_RESOURCE_BARRIER_TYPE_ALIASING: UINT = 1;
pub const D3D12DDI_RESOURCE_BARRIER_TYPE_UAV: UINT = 2;

pub const D3D12DDI_HT_COMMAND_QUEUE: UINT = 19;
pub const D3D12DDI_HT_COMMAND_ALLOCATOR: UINT = 20;
pub const D3D12DDI_HT_PIPELINE_STATE: UINT = 21;
pub const D3D12DDI_HT_COMMAND_LIST: UINT = 22;
pub const D3D12DDI_HT_FENCE: UINT = 23;
pub const D3D12DDI_HT_DESCRIPTOR_HEAP: UINT = 24;
pub const D3D12DDI_HT_HEAP: UINT = 25;
pub const D3D12DDI_HT_QUERY_HEAP: UINT = 27;
pub const D3D12DDI_HT_COMMAND_SIGNATURE: UINT = 28;

pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_DRAW: UINT = 0;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED: UINT = 1;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_DISPATCH: UINT = 2;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_VERTEX_BUFFER_VIEW: UINT = 3;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_INDEX_BUFFER_VIEW: UINT = 4;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_CONSTANT: UINT = 5;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_CONSTANT_BUFFER_VIEW: UINT = 6;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW: UINT = 7;
pub const D3D12DDI_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW: UINT = 8;

pub const D3D12DDI_QUERY_TYPE_OCCLUSION: UINT = 0;
pub const D3D12DDI_QUERY_TYPE_BINARY_OCCLUSION: UINT = 1;
pub const D3D12DDI_QUERY_TYPE_TIMESTAMP: UINT = 2;
pub const D3D12DDI_QUERY_TYPE_PIPELINE_STATISTICS: UINT = 3;
pub const D3D12DDI_QUERY_TYPE_SO_STATISTICS_STREAM0: UINT = 4;

// ---------------------------------------------------------------------------
// Adapter Bootstrap & Caps Structs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_TABLE_REQUEST {
    pub tableType: UINT,
    pub numTables: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_CALCPRIVATEDEVICESIZE {
    pub Interface: UINT,
    pub Version: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct D3D12DDIARG_GETCAPS {
    pub Type: UINT,
    pub pInfo: PVOID,
    pub pData: PVOID,
    pub DataSize: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_CORELAYER_DEVICECALLBACKS_0003 {
    pub pfnSetErrorCb: Option<unsafe extern "system" fn(D3D12DDI_HRTDEVICE, HRESULT)>,
    pub pfnSetCommandListErrorCb:
        Option<unsafe extern "system" fn(D3D12DDI_HRTCOMMANDLIST, HRESULT)>,
    pub pfnSetCommandListDDITableCb:
        Option<unsafe extern "system" fn(D3D12DDI_HRTCOMMANDLIST, D3D12DDI_HRTTABLE)>,
    pub pfnCreateContextCb: PVOID,
    pub pfnCreateContextVirtualCb: Option<
        unsafe extern "system" fn(
            D3D12DDI_HRTCOMMANDQUEUE,
            *mut D3DDDICB_CREATECONTEXTVIRTUAL,
        ) -> HRESULT,
    >,
    pub pfnDestroyContextCb: PVOID,
    pub pfnCreatePagingQueueCb: Option<
        unsafe extern "system" fn(
            D3D12DDI_HRTCOMMANDQUEUE,
            *mut D3DDDICB_CREATEPAGINGQUEUE,
        ) -> HRESULT,
    >,
    pub pfnDestroyPagingQueueCb: Option<
        unsafe extern "system" fn(
            D3D12DDI_HRTCOMMANDQUEUE,
            *const D3DDDI_DESTROYPAGINGQUEUE,
        ) -> HRESULT,
    >,
    pub pfnMakeResidentCb: Option<
        unsafe extern "system" fn(
            D3D12DDI_HRTDEVICE,
            D3D12DDI_HRTPAGINGQUEUE,
            *mut D3DDDI_MAKERESIDENT,
        ) -> HRESULT,
    >,
    pub pfnEvictCb:
        Option<unsafe extern "system" fn(D3D12DDI_HRTDEVICE, *const D3DDDICB_EVICT) -> HRESULT>,
    pub pfnReclaimAllocations2Cb: PVOID,
    pub pfnOfferAllocationsCb: PVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATEDEVICE_0003 {
    pub hRTDevice: D3D12DDI_HRTDEVICE,
    pub Interface: UINT,
    pub Version: UINT,
    pub pKTCallbacks: *const D3DDDI_DEVICECALLBACKS,
    pub hDrvDevice: D3D12DDI_HDEVICE,
    pub p12UMCallbacks: *const D3D12DDI_CORELAYER_DEVICECALLBACKS_0003,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_ADAPTERFUNCS {
    pub pfnCalcPrivateDeviceSize: Option<
        unsafe extern "system" fn(
            D3D12DDI_HADAPTER,
            *const D3D12DDIARG_CALCPRIVATEDEVICESIZE,
        ) -> SIZE_T,
    >,
    pub pfnCreateDevice: Option<
        unsafe extern "system" fn(
            D3D12DDI_HADAPTER,
            *const D3D12DDIARG_CREATEDEVICE_0003,
        ) -> HRESULT,
    >,
    pub pfnCloseAdapter: Option<unsafe extern "system" fn(D3D12DDI_HADAPTER) -> HRESULT>,
    pub pfnGetSupportedVersions:
        Option<unsafe extern "system" fn(D3D12DDI_HADAPTER, *mut u32, *mut u64) -> HRESULT>,
    pub pfnGetCaps:
        Option<unsafe extern "system" fn(D3D12DDI_HADAPTER, *const D3D12DDIARG_GETCAPS) -> HRESULT>,
    pub pfnGetOptionalDDITables: Option<
        unsafe extern "system" fn(
            D3D12DDI_HADAPTER,
            *mut u32,
            *mut D3D12DDI_TABLE_REQUEST,
        ) -> HRESULT,
    >,
    pub pfnFillDDITable: Option<
        unsafe extern "system" fn(
            D3D12DDI_HADAPTER,
            UINT,
            PVOID,
            SIZE_T,
            UINT,
            D3D12DDI_HRTTABLE,
        ) -> HRESULT,
    >,
    pub pfnDestroyDevice: Option<unsafe extern "system" fn(D3D12DDI_HDEVICE)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_OPENADAPTER {
    pub hRTAdapter: D3D12DDI_HRTADAPTER,
    pub hAdapter: D3D12DDI_HADAPTER,
    pub pAdapterCallbacks: *const D3DDDI_ADAPTERCALLBACKS,
    pub pAdapterFuncs: *mut D3D12DDI_ADAPTERFUNCS,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_TEXTURE_LAYOUT_CAPS {
    pub DeviceDependentLayoutCount: UINT,
    pub DeviceDependentSwizzleCount: UINT,
    pub Supports64KStandardSwizzle: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_TEXTURE_LAYOUT_CAPS_0001 {
    pub DeviceDependentLayoutCount: UINT,
    pub DeviceDependentSwizzleCount: UINT,
    pub Supports64KStandardSwizzle: BOOL,
    pub SupportsRowMajorTexture: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_MEMORY_ARCHITECTURE_CAPS {
    pub UMA: BOOL,
    pub IOCoherent: BOOL,
    pub CacheCoherent: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_ROW_MAJOR_LAYOUT_SUB_CAPS {
    pub MaxElementSize: UINT16,
    pub BaseOffsetAlignment: UINT16,
    pub PitchAlignment: UINT16,
    pub DepthPitchAlignment: UINT16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_ROW_MAJOR_LAYOUT_CAPS {
    pub SubCaps: [D3D12DDI_ROW_MAJOR_LAYOUT_SUB_CAPS; 2],
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_SHADER_CAPS_0003 {
    pub MinPrecision: UINT,
    pub Doubles: BOOL,
    pub ShaderSpecifiedStencilRef: BOOL,
    pub TypedUAVLoadAdditionalFormats: BOOL,
    pub ROVs: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_ARCHITECTURE_INFO_DATA {
    pub TileBasedDeferredRenderer: BOOL,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_D3D12_OPTIONS_DATA_0003 {
    pub ResourceBindingTier: UINT,
    pub ConservativeRasterizationTier: UINT,
    pub TiledResourcesTier: UINT,
    pub CrossNodeSharingTier: UINT,
    pub VPAndRTArrayIndexFromAnyShaderFeedingRasterizerSupportedWithoutGSEmulation: BOOL,
    pub OutputMergerLogicOp: BOOL,
    pub ResourceHeapTier: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_GPUVA_CAPS_0004 {
    pub MaxGPUVirtualAddressBitsPerResource: UINT,
}

// ---------------------------------------------------------------------------
// Pipeline States & Shaders
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_INPUT_ELEMENT_DESC {
    pub InputSlot: UINT,
    pub AlignedByteOffset: UINT,
    pub Format: UINT,
    pub InputSlotClass: UINT,
    pub InstanceDataStepRate: UINT,
    pub InputRegister: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATEELEMENTLAYOUT {
    pub pVertexElements: *const D3D12DDIARG_INPUT_ELEMENT_DESC,
    pub NumElements: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_RENDER_TARGET_BLEND_DESC {
    pub BlendEnable: BOOL,
    pub LogicOpEnable: BOOL,
    pub SrcBlend: UINT,
    pub DestBlend: UINT,
    pub BlendOp: UINT,
    pub SrcBlendAlpha: UINT,
    pub DestBlendAlpha: UINT,
    pub BlendOpAlpha: UINT,
    pub LogicOp: UINT,
    pub RenderTargetWriteMask: UINT8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_BLEND_DESC {
    pub AlphaToCoverageEnable: BOOL,
    pub IndependentBlendEnable: BOOL,
    pub RenderTarget: [D3D12DDI_RENDER_TARGET_BLEND_DESC; 8],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_DEPTH_STENCILOP_DESC {
    pub StencilFailOp: UINT,
    pub StencilDepthFailOp: UINT,
    pub StencilPassOp: UINT,
    pub StencilFunc: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_DEPTH_STENCIL_DESC {
    pub DepthEnable: BOOL,
    pub DepthWriteMask: UINT,
    pub DepthFunc: UINT,
    pub StencilEnable: BOOL,
    pub FrontEnable: BOOL,
    pub BackEnable: BOOL,
    pub StencilReadMask: UINT8,
    pub StencilWriteMask: UINT8,
    pub FrontFace: D3D12DDI_DEPTH_STENCILOP_DESC,
    pub BackFace: D3D12DDI_DEPTH_STENCILOP_DESC,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_RASTERIZER_DESC {
    pub FillMode: UINT,
    pub CullMode: UINT,
    pub FrontCounterClockwise: BOOL,
    pub DepthBias: INT,
    pub DepthBiasClamp: f32,
    pub SlopeScaledDepthBias: f32,
    pub DepthClipEnable: BOOL,
    pub ScissorEnable: BOOL,
    pub MultisampleEnable: BOOL,
    pub AntialiasedLineEnable: BOOL,
    pub ForcedSampleCount: UINT,
    pub ConservativeRasterizationMode: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_SIGNATURE_ENTRY {
    pub SystemValue: UINT,
    pub Register: UINT,
    pub Mask: UINT8,
    pub RegisterComponentType: UINT,
    pub MinPrecision: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_STAGE_IO_SIGNATURES {
    pub pInputSignature: *const D3D12DDIARG_SIGNATURE_ENTRY,
    pub NumInputSignatureEntries: UINT,
    pub pOutputSignature: *const D3D12DDIARG_SIGNATURE_ENTRY,
    pub NumOutputSignatureEntries: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_TESSELLATION_IO_SIGNATURES {
    pub pInputSignature: *const D3D12DDIARG_SIGNATURE_ENTRY,
    pub NumInputSignatureEntries: UINT,
    pub pOutputSignature: *const D3D12DDIARG_SIGNATURE_ENTRY,
    pub NumOutputSignatureEntries: UINT,
    pub pPatchConstantSignature: *const D3D12DDIARG_SIGNATURE_ENTRY,
    pub NumPatchConstantSignatureEntries: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_STREAM_OUTPUT_DECLARATION_ENTRY {
    pub Stream: UINT,
    pub OutputSlot: UINT,
    pub RegisterIndex: UINT,
    pub RegisterMask: UINT8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_GEOMETRY_SHADER_WITH_STREAM_OUTPUT {
    pub pShaderCode: *const UINT,
    pub hRootSignature: D3D12DDI_HROOTSIGNATURE,
    pub pOutputStreamDecl: *const D3D12DDIARG_STREAM_OUTPUT_DECLARATION_ENTRY,
    pub NumEntries: UINT,
    pub BufferStridesInBytes: *const UINT,
    pub NumStrides: UINT,
    pub RasterizedStream: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_PIPELINE_STATE_0001 {
    pub hDrvPipelineState: D3D12DDI_HPIPELINESTATE,
    pub hComputeShader: D3D12DDI_HSHADER,
    pub hVertexShader: D3D12DDI_HSHADER,
    pub hPixelShader: D3D12DDI_HSHADER,
    pub hDomainShader: D3D12DDI_HSHADER,
    pub hHullShader: D3D12DDI_HSHADER,
    pub hGeometryShader: D3D12DDI_HSHADER,
    pub hRootSignature: D3D12DDI_HROOTSIGNATURE,
    pub hBlendState: D3D12DDI_HBLENDSTATE,
    pub SampleMask: UINT,
    pub hRasterizerState: D3D12DDI_HRASTERIZERSTATE,
    pub hDepthStencilState: D3D12DDI_HDEPTHSTENCILSTATE,
    pub hElementLayout: D3D12DDI_HELEMENTLAYOUT,
    pub IBStripCutValue: UINT,
    pub PrimitiveTopologyType: UINT,
    pub NumRenderTargets: UINT,
    pub RTVFormats: [UINT; 8],
    pub DSVFormat: UINT,
    pub SampleDesc: DXGI_SAMPLE_DESC,
    pub NodeMask: UINT,
}

// ---------------------------------------------------------------------------
// Command Queue / Allocator / List / Fence
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATECOMMANDQUEUE_0001 {
    pub hDrvCommandQueue: D3D12DDI_HCOMMANDQUEUE,
    pub hRTCommandQueue: D3D12DDI_HRTCOMMANDQUEUE,
    pub QueueFlags: UINT,
    pub NodeMask: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATECOMMANDALLOCATOR {
    pub hDrvCommandAllocator: D3D12DDI_HCOMMANDALLOCATOR,
    pub Type: UINT,
    pub QueueFlags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_COMMAND_LIST_0001 {
    pub hDrvCommandList: D3D12DDI_HCOMMANDLIST,
    pub hRTCommandList: D3D12DDI_HRTCOMMANDLIST,
    pub hDrvCommandAllocator: D3D12DDI_HCOMMANDALLOCATOR,
    pub Type: UINT,
    pub QueueFlags: UINT,
    pub ID: u64,
    pub CommandListFlags: UINT,
    pub NodeMask: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_RESETCOMMANDLIST {
    pub hDrvCommandAllocator: D3D12DDI_HCOMMANDALLOCATOR,
    pub Slot: UINT,
    pub ID: u64,
    pub CommandListFlags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_FENCE_PLACEMENT {
    pub BaseAddress: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_FENCE {
    pub FenceValue: D3D12DDI_FENCE_PLACEMENT,
    pub FenceMonitoredValue: D3D12DDI_FENCE_PLACEMENT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_FENCE {
    pub FenceCount: UINT,
    pub Fences: *mut D3D12DDI_FENCE,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_FENCE_OPERATION {
    pub Fence: D3D12DDI_HFENCE,
    pub Value: u64,
    pub PhysicalAdapterMask: UINT,
}

// ---------------------------------------------------------------------------
// Descriptor Heaps, Views, and Root Signature
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_CREATE_DESCRIPTOR_HEAP_0001 {
    pub Type: UINT,
    pub NumDescriptors: UINT,
    pub Flags: UINT,
    pub NodeMask: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct D3D12DDI_CPU_DESCRIPTOR_HANDLE {
    pub ptr: SIZE_T,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct D3D12DDI_GPU_DESCRIPTOR_HANDLE {
    pub ptr: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_BUFFER_SHADER_RESOURCE_VIEW {
    pub FirstElement: u64,
    pub NumElements: UINT,
    pub StructureByteStride: UINT,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX1D_SHADER_RESOURCE_VIEW {
    pub MostDetailedMip: UINT,
    pub FirstArraySlice: UINT,
    pub MipLevels: UINT,
    pub ArraySize: UINT,
    pub ResourceMinLODClamp: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX2D_SHADER_RESOURCE_VIEW_0002 {
    pub MostDetailedMip: UINT,
    pub FirstArraySlice: UINT,
    pub MipLevels: UINT,
    pub ArraySize: UINT,
    pub PlaneSlice: UINT,
    pub ResourceMinLODClamp: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX3D_SHADER_RESOURCE_VIEW {
    pub MostDetailedMip: UINT,
    pub MipLevels: UINT,
    pub ResourceMinLODClamp: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEXCUBE_SHADER_RESOURCE_VIEW {
    pub MostDetailedMip: UINT,
    pub MipLevels: UINT,
    pub First2DArrayFace: UINT,
    pub NumCubes: UINT,
    pub ResourceMinLODClamp: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002_UNION {
    pub Buffer: D3D12DDIARG_BUFFER_SHADER_RESOURCE_VIEW,
    pub Tex1D: D3D12DDIARG_TEX1D_SHADER_RESOURCE_VIEW,
    pub Tex2D: D3D12DDIARG_TEX2D_SHADER_RESOURCE_VIEW_0002,
    pub Tex3D: D3D12DDIARG_TEX3D_SHADER_RESOURCE_VIEW,
    pub TexCube: D3D12DDIARG_TEXCUBE_SHADER_RESOURCE_VIEW,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002 {
    pub hDrvResource: D3D12DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Shader4ComponentMapping: UINT,
    pub u: D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002_UNION,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_CONSTANT_BUFFER_VIEW_DESC {
    pub BufferLocation: D3D12DDI_GPU_VIRTUAL_ADDRESS,
    pub SizeInBytes: UINT,
    pub Padding: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_SAMPLER_DESC {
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_SAMPLER {
    pub pSamplerDesc: *const D3D12DDI_SAMPLER_DESC,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_BUFFER_UNORDERED_ACCESS_VIEW {
    pub hDrvCounterResource: D3D12DDI_HRESOURCE,
    pub FirstElement: u64,
    pub NumElements: UINT,
    pub StructureByteStride: UINT,
    pub CounterOffsetInBytes: u64,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX1D_UNORDERED_ACCESS_VIEW {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX2D_UNORDERED_ACCESS_VIEW_0002 {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
    pub PlaneSlice: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX3D_UNORDERED_ACCESS_VIEW {
    pub MipSlice: UINT,
    pub FirstW: UINT,
    pub WSize: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002_UNION {
    pub Buffer: D3D12DDIARG_BUFFER_UNORDERED_ACCESS_VIEW,
    pub Tex1D: D3D12DDIARG_TEX1D_UNORDERED_ACCESS_VIEW,
    pub Tex2D: D3D12DDIARG_TEX2D_UNORDERED_ACCESS_VIEW_0002,
    pub Tex3D: D3D12DDIARG_TEX3D_UNORDERED_ACCESS_VIEW,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002 {
    pub hDrvResource: D3D12DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub u: D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002_UNION,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_BUFFER_RENDER_TARGET_VIEW {
    pub FirstElement: u64,
    pub NumElements: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX2D_RENDER_TARGET_VIEW_0002 {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
    pub PlaneSlice: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX3D_RENDER_TARGET_VIEW {
    pub MipSlice: UINT,
    pub FirstW: UINT,
    pub WSize: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002_UNION {
    pub Buffer: D3D12DDIARG_BUFFER_RENDER_TARGET_VIEW,
    pub Tex2D: D3D12DDIARG_TEX2D_RENDER_TARGET_VIEW_0002,
    pub Tex3D: D3D12DDIARG_TEX3D_RENDER_TARGET_VIEW,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002 {
    pub hDrvResource: D3D12DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub u: D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002_UNION,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_TEX2D_DEPTH_STENCIL_VIEW {
    pub MipSlice: UINT,
    pub FirstArraySlice: UINT,
    pub ArraySize: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_DEPTH_STENCIL_VIEW {
    pub hDrvResource: D3D12DDI_HRESOURCE,
    pub Format: UINT,
    pub ResourceDimension: UINT,
    pub Flags: UINT,
    pub Tex2D: D3D12DDIARG_TEX2D_DEPTH_STENCIL_VIEW,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_DESCRIPTOR_RANGE {
    pub RangeType: UINT,
    pub NumDescriptors: UINT,
    pub BaseShaderRegister: UINT,
    pub RegisterSpace: UINT,
    pub OffsetInDescriptorsFromTableStart: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_ROOT_DESCRIPTOR_TABLE {
    pub NumDescriptorRanges: UINT,
    pub pDescriptorRanges: *const D3D12DDI_DESCRIPTOR_RANGE,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_ROOT_CONSTANTS {
    pub ShaderRegister: UINT,
    pub RegisterSpace: UINT,
    pub Num32BitValues: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_ROOT_DESCRIPTOR {
    pub ShaderRegister: UINT,
    pub RegisterSpace: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDI_ROOT_PARAMETER_UNION {
    pub DescriptorTable: D3D12DDI_ROOT_DESCRIPTOR_TABLE,
    pub Constants: D3D12DDI_ROOT_CONSTANTS,
    pub Descriptor: D3D12DDI_ROOT_DESCRIPTOR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_ROOT_PARAMETER {
    pub ParameterType: UINT,
    pub u: D3D12DDI_ROOT_PARAMETER_UNION,
    pub ShaderVisibility: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_STATIC_SAMPLER {
    pub Filter: UINT,
    pub AddressU: UINT,
    pub AddressV: UINT,
    pub AddressW: UINT,
    pub MipLODBias: f32,
    pub MaxAnisotropy: UINT,
    pub ComparisonFunc: UINT,
    pub BorderColor: UINT,
    pub MinLOD: f32,
    pub MaxLOD: f32,
    pub ShaderRegister: UINT,
    pub RegisterSpace: UINT,
    pub ShaderVisibility: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_ROOT_SIGNATURE {
    pub NumParameters: UINT,
    pub pRootParameters: *const D3D12DDI_ROOT_PARAMETER,
    pub NumStaticSamplers: UINT,
    pub pStaticSamplers: *const D3D12DDI_STATIC_SAMPLER,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_ROOT_SIGNATURE_0001 {
    pub pRootSignature: *const D3D12DDI_ROOT_SIGNATURE,
    pub NodeMask: UINT,
}

// ---------------------------------------------------------------------------
// Heaps, Resources, Residency, Allocation Info
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_CREATEHEAP_0001 {
    pub ByteSize: u64,
    pub Alignment: u64,
    pub MemoryPool: UINT,
    pub CPUPageProperty: UINT,
    pub Flags: UINT,
    pub CreationNodeMask: UINT,
    pub VisibleNodeMask: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_HANDLE_AND_TYPE {
    pub Handle: PVOID,
    pub Type: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_ROW_MAJOR_RESOURCE_LAYOUT {
    pub RowPitch: UINT,
    pub SlicePitch: UINT,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3D12DDIARG_HRESOURCE_PLACEMENT {
    pub hResource: D3D12DDI_HRESOURCE,
    pub Offset: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3D12DDIARG_BUFFER_PLACEMENT {
    pub UMD: D3D12DDIARG_HRESOURCE_PLACEMENT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATERESOURCE_0003 {
    pub ReuseBufferGPUVA: D3D12DDIARG_BUFFER_PLACEMENT,
    pub ResourceType: UINT,
    pub Width: u64,
    pub Height: UINT,
    pub DepthOrArraySize: UINT16,
    pub MipLevels: UINT16,
    pub Format: UINT,
    pub SampleDesc: DXGI_SAMPLE_DESC,
    pub Layout: UINT,
    pub Flags: UINT,
    pub InitialResourceState: UINT,
    pub pRowMajorLayout: *const D3D12DDIARG_ROW_MAJOR_RESOURCE_LAYOUT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_DEPTH_STENCIL_VALUES {
    pub Depth: f32,
    pub Stencil: UINT8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDI_CLEAR_VALUES_UNION {
    pub Color: [f32; 4],
    pub DepthStencil: D3D12DDI_DEPTH_STENCIL_VALUES,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_CLEAR_VALUES {
    pub Format: UINT,
    pub u: D3D12DDI_CLEAR_VALUES_UNION,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_OPENHEAP_0003 {
    pub NumAllocations: UINT,
    pub pOpenAllocationInfo: *mut D3DDDI_OPENALLOCATIONINFO,
    pub hKMResource: D3D12DDI_HKMRESOURCE,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub InitialResourceState: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_MAKERESIDENT_0001 {
    pub NumAdapters: UINT,
    pub pRTPagingQueue: *const D3D12DDI_HRTPAGINGQUEUE,
    pub NumObjects: UINT,
    pub pObjects: *const D3D12DDI_HANDLE_AND_TYPE,
    pub Flags: UINT,
    pub pPagingFenceValue: *mut u64,
    pub WaitMask: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_EVICT {
    pub NumObjects: UINT,
    pub pObjects: *const D3D12DDI_HANDLE_AND_TYPE,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_OFFERRESOURCES {
    pub NumObjects: UINT,
    pub pObjects: *const D3D12DDI_HANDLE_AND_TYPE,
    pub Priority: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_RECLAIMRESOURCES_0001 {
    pub NumAdapters: UINT,
    pub pRTPagingQueue: *const D3D12DDI_HRTPAGINGQUEUE,
    pub NumObjects: UINT,
    pub pObjects: *const D3D12DDI_HANDLE_AND_TYPE,
    pub pDiscarded: *mut BOOL,
    pub pPagingFenceValue: *mut u64,
    pub WaitMask: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_HEAP_AND_RESOURCE_SIZES {
    pub Heap: SIZE_T,
    pub Resource: SIZE_T,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_RESOURCE_ALLOCATION_INFO {
    pub ResourceDataSize: u64,
    pub AdditionalDataHeaderSize: u64,
    pub AdditionalDataSize: u64,
    pub ResourceDataAlignment: u64,
    pub AdditionalDataHeaderAlignment: u64,
    pub AdditionalDataAlignment: u64,
    pub Layout: UINT,
    pub MipLevelSwizzleTransition: UINT8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_SUBRESOURCE_INFO {
    pub Offset: u64,
    pub RowStride: u64,
    pub DepthStride: u64,
    pub RowBytePreSwizzleOffset: UINT16,
    pub ColumnPreSwizzleOffset: UINT16,
    pub DepthPreSwizzleOffset: UINT16,
}

// ---------------------------------------------------------------------------
// Queries, Command Signature, Copies, Barriers, Present, Views
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_CREATE_QUERY_HEAP_0001 {
    pub Type: UINT,
    pub Count: UINT,
    pub NodeMask: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_INDIRECT_ARGUMENT_CONSTANT {
    pub RootParameterIndex: UINT,
    pub DestOffsetIn32BitValues: UINT,
    pub Num32BitValuesToSet: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDI_INDIRECT_ARGUMENT_DESC_UNION {
    pub Slot: UINT,
    pub Constant: D3D12DDI_INDIRECT_ARGUMENT_CONSTANT,
    pub RootParameterIndex: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_INDIRECT_ARGUMENT_DESC {
    pub Type: UINT,
    pub u: D3D12DDI_INDIRECT_ARGUMENT_DESC_UNION,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_CREATE_COMMAND_SIGNATURE_0001 {
    pub ByteStride: UINT,
    pub NumArgumentDescs: UINT,
    pub pArgumentDescs: *const D3D12DDI_INDIRECT_ARGUMENT_DESC,
    pub hRootSignature: D3D12DDI_HROOTSIGNATURE,
    pub NodeMask: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_PLACED_RESOURCE {
    pub Layout: UINT,
    pub pLayout: *const core::ffi::c_void,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT {
    pub Format: UINT,
    pub PhysicalWidth: UINT,
    pub PhysicalHeight: UINT,
    pub PhysicalDepth: UINT,
    pub Pitch: UINT,
    pub SlicePitch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDIARG_VIRTUAL_SUBRESOURCE_PITCHED_LAYOUT {
    pub Format: UINT,
    pub VirtualWidth: UINT,
    pub VirtualHeight: UINT,
    pub VirtualDepth: UINT,
    pub PhysicalWidth: UINT,
    pub PhysicalHeight: UINT,
    pub PhysicalDepth: UINT,
    pub Pitch: UINT,
    pub SlicePitch: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_BOX {
    pub Left: LONG,
    pub Top: LONG,
    pub Front: LONG,
    pub Right: LONG,
    pub Bottom: LONG,
    pub Back: LONG,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_DISCARD_RESOURCE_0003 {
    pub NumRects: UINT,
    pub pRects: *const RECT,
    pub FirstSubresource: UINT,
    pub NumSubresources: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_RESOURCE_TRANSITION_BARRIER_0003 {
    pub hResource: D3D12DDI_HRESOURCE,
    pub Subresource: UINT,
    pub StateBefore: UINT,
    pub StateAfter: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_RESOURCE_ALIASING_BARRIER {
    pub hResourceBefore: D3D12DDI_HRESOURCE,
    pub hResourceAfter: D3D12DDI_HRESOURCE,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_RESOURCE_UAV_BARRIER {
    pub hResource: D3D12DDI_HRESOURCE,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union D3D12DDIARG_RESOURCE_BARRIER_0003_UNION {
    pub Transition: D3D12DDI_RESOURCE_TRANSITION_BARRIER_0003,
    pub Aliasing: D3D12DDI_RESOURCE_ALIASING_BARRIER,
    pub UAV: D3D12DDI_RESOURCE_UAV_BARRIER,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_RESOURCE_BARRIER_0003 {
    pub Type: UINT,
    pub Flags: UINT,
    pub u: D3D12DDIARG_RESOURCE_BARRIER_0003_UNION,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_BLT {
    pub hDstResource: D3D12DDI_HRESOURCE,
    pub DstSubresource: UINT,
    pub DstLeft: UINT,
    pub DstTop: UINT,
    pub DstRight: UINT,
    pub DstBottom: UINT,
    pub hSrcResource: D3D12DDI_HRESOURCE,
    pub SrcSubresource: UINT,
    pub SrcLeft: UINT,
    pub SrcTop: UINT,
    pub SrcRight: UINT,
    pub SrcBottom: UINT,
    pub Flags: UINT,
    pub Rotate: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_ARG_PRESENTSURFACE {
    pub hSurface: D3D12DDI_HRESOURCE,
    pub SubResourceIndex: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDIARG_PRESENT_0001 {
    pub phSurfacesToPresent: *const D3D12DDI_ARG_PRESENTSURFACE,
    pub SurfacesToPresent: UINT,
    pub hDstResource: D3D12DDI_HRESOURCE,
    pub DstSubResourceIndex: UINT,
    pub Flags: UINT,
    pub FlipInterval: UINT,
    pub VidPnSourceID: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub pDirtyRects: *const RECT,
    pub DirtyRects: UINT,
    pub PrivateDriverDataSize: UINT,
    pub pPrivateDriverData: PVOID,
    pub OptimizeForComposition: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_PRESENT_0003 {
    pub hSrcAllocation: D3DKMT_HANDLE,
    pub hDstAllocation: D3DKMT_HANDLE,
    pub hContext: HANDLE,
    pub BroadcastContextCount: UINT,
    pub BroadcastContext: [HANDLE; 64],
    pub BroadcastSrcAllocation: [D3DKMT_HANDLE; 64],
    pub BroadcastDstAllocation: [D3DKMT_HANDLE; 64],
    pub AddedGpuWork: BOOL,
    pub BackBufferMultiplicity: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_VIEWPORT {
    pub TopLeftX: f32,
    pub TopLeftY: f32,
    pub Width: f32,
    pub Height: f32,
    pub MinDepth: f32,
    pub MaxDepth: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_INDEX_BUFFER_VIEW {
    pub BufferLocation: D3D12DDI_GPU_VIRTUAL_ADDRESS,
    pub SizeInBytes: UINT,
    pub Format: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_VERTEX_BUFFER_VIEW {
    pub BufferLocation: D3D12DDI_GPU_VIRTUAL_ADDRESS,
    pub SizeInBytes: UINT,
    pub StrideInBytes: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3D12DDI_STREAM_OUTPUT_BUFFER_VIEW {
    pub BufferLocation: D3D12DDI_GPU_VIRTUAL_ADDRESS,
    pub SizeInBytes: u64,
    pub BufferFilledSizeLocation: D3D12DDI_GPU_VIRTUAL_ADDRESS,
}

// ---------------------------------------------------------------------------
// DDI Function Tables (`0003` R0)
// ---------------------------------------------------------------------------

/// `D3D12DDI_DEVICE_FUNCS_CORE_0003` (89 pointers: 712 bytes x64 / 356 bytes x86).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_DEVICE_FUNCS_CORE_0003 {
    pub pfnCheckFormatSupport: PVOID,                       // 0
    pub pfnCheckMultisampleQualityLevels: PVOID,            // 1
    pub pfnGetMipPacking: PVOID,                            // 2
    pub pfnCalcPrivateElementLayoutSize: PVOID,             // 3
    pub pfnCreateElementLayout: PVOID,                      // 4
    pub pfnDestroyElementLayout: PVOID,                     // 5
    pub pfnCalcPrivateBlendStateSize: PVOID,                // 6
    pub pfnCreateBlendState: PVOID,                         // 7
    pub pfnDestroyBlendState: PVOID,                        // 8
    pub pfnCalcPrivateDepthStencilStateSize: PVOID,         // 9
    pub pfnCreateDepthStencilState: PVOID,                  // 10
    pub pfnDestroyDepthStencilState: PVOID,                 // 11
    pub pfnCalcPrivateRasterizerStateSize: PVOID,           // 12
    pub pfnCreateRasterizerState: PVOID,                    // 13
    pub pfnDestroyRasterizerState: PVOID,                   // 14
    pub pfnCalcPrivateShaderSize: PVOID,                    // 15
    pub pfnCreateVertexShader: PVOID,                       // 16
    pub pfnCreatePixelShader: PVOID,                        // 17
    pub pfnCreateGeometryShader: PVOID,                     // 18
    pub pfnCreateComputeShader: PVOID,                      // 19
    pub pfnCalcPrivateGeometryShaderWithStreamOutput: PVOID,// 20
    pub pfnCreateGeometryShaderWithStreamOutput: PVOID,     // 21
    pub pfnCalcPrivateTessellationShaderSize: PVOID,        // 22
    pub pfnCreateHullShader: PVOID,                         // 23
    pub pfnCreateDomainShader: PVOID,                       // 24
    pub pfnDestroyShader: PVOID,                            // 25
    pub pfnCalcPrivateCommandQueueSize: PVOID,              // 26
    pub pfnCreateCommandQueue: PVOID,                       // 27
    pub pfnDestroyCommandQueue: PVOID,                      // 28
    pub pfnCalcPrivateCommandAllocatorSize: PVOID,          // 29
    pub pfnCreateCommandAllocator: PVOID,                   // 30
    pub pfnDestroyCommandAllocator: PVOID,                  // 31
    pub pfnResetCommandAllocator: PVOID,                    // 32
    pub pfnCalcPrivatePipelineStateSize: PVOID,             // 33
    pub pfnCreatePipelineState: PVOID,                      // 34
    pub pfnDestroyPipelineState: PVOID,                     // 35
    pub pfnCalcPrivateCommandListSize: PVOID,               // 36
    pub pfnCreateCommandList: PVOID,                        // 37
    pub pfnDestroyCommandList: PVOID,                       // 38
    pub pfnCalcPrivateFenceSize: PVOID,                     // 39
    pub pfnCreateFence: PVOID,                              // 40
    pub pfnDestroyFence: PVOID,                             // 41
    pub pfnCalcPrivateDescriptorHeapSize: PVOID,            // 42
    pub pfnCreateDescriptorHeap: PVOID,                     // 43
    pub pfnDestroyDescriptorHeap: PVOID,                    // 44
    pub pfnGetDescriptorSizeInBytes: PVOID,                 // 45
    pub pfnGetCPUDescriptorHandleForHeapStart: PVOID,       // 46
    pub pfnGetGPUDescriptorHandleForHeapStart: PVOID,       // 47
    pub pfnCreateShaderResourceView: PVOID,                 // 48
    pub pfnCreateConstantBufferView: PVOID,                 // 49
    pub pfnCreateSampler: PVOID,                            // 50
    pub pfnCreateUnorderedAccessView: PVOID,                // 51
    pub pfnCreateRenderTargetView: PVOID,                   // 52
    pub pfnCreateDepthStencilView: PVOID,                   // 53
    pub pfnCalcPrivateRootSignatureSize: PVOID,             // 54
    pub pfnCreateRootSignature: PVOID,                      // 55
    pub pfnDestroyRootSignature: PVOID,                     // 56
    pub pfnSerializeObject: PVOID,                          // 57
    pub pfnDestroyObjectSerialization: PVOID,               // 58
    pub pfnCalcPrivateDeserializedObjectSize: PVOID,        // 59
    pub pfnCreateDeserializedObject: PVOID,                 // 60
    pub pfnMapHeap: PVOID,                                  // 61
    pub pfnUnmapHeap: PVOID,                                // 62
    pub pfnCalcPrivateHeapAndResourceSizes: PVOID,          // 63
    pub pfnCreateHeapAndResource: PVOID,                    // 64
    pub pfnDestroyHeapAndResource: PVOID,                   // 65
    pub pfnMakeResident: PVOID,                             // 66
    pub pfnEvict: PVOID,                                    // 67
    pub pfnCalcPrivateOpenedHeapAndResourceSizes: PVOID,    // 68
    pub pfnOpenHeapAndResource: PVOID,                      // 69
    pub pfnCopyDescriptors: PVOID,                          // 70
    pub pfnCopyDescriptorsSimple: PVOID,                    // 71
    pub pfnCalcPrivateQueryHeapSize: PVOID,                 // 72
    pub pfnCreateQueryHeap: PVOID,                          // 73
    pub pfnDestroyQueryHeap: PVOID,                         // 74
    pub pfnCalcPrivateCommandSignatureSize: PVOID,          // 75
    pub pfnCreateCommandSignature: PVOID,                   // 76
    pub pfnDestroyCommandSignature: PVOID,                  // 77
    pub pfnCheckResourceVirtualAddress: PVOID,              // 78
    pub pfnCheckResourceAllocationInfo: PVOID,              // 79
    pub pfnCheckSubresourceInfo: PVOID,                     // 80
    pub pfnCheckExistingResourceAllocationInfo: PVOID,      // 81
    pub pfnOfferResources: PVOID,                           // 82
    pub pfnReclaimResources: PVOID,                         // 83
    pub pfnGetImplicitPhysicalAdapterMask: PVOID,           // 84
    pub pfnGetPresentPrivateDriverDataSize: PVOID,          // 85
    pub pfnQueryNodeMap: PVOID,                             // 86
    pub pfnRetrieveShaderComment: PVOID,                    // 87
    pub pfnCheckResourceAllocationHandle: PVOID,            // 88
}

/// `D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001` (7 pointers: 56 bytes x64 / 28 bytes x86).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001 {
    pub pfnExecuteCommandLists: PVOID, // 0
    pub pfnUnused: PVOID,              // 1
    pub pfnUnused2: PVOID,             // 2
    pub pfnUpdateTileMappings: PVOID,  // 3
    pub pfnCopyTileMappings: PVOID,    // 4
    pub pfnSignalFence: PVOID,         // 5
    pub pfnWaitForFence: PVOID,        // 6
}

/// `D3D12DDI_COMMAND_LIST_FUNCS_3D_0003` (51 pointers: 408 bytes x64 / 204 bytes x86).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3D12DDI_COMMAND_LIST_FUNCS_3D_0003 {
    pub pfnCloseCommandList: PVOID,                    // 0
    pub pfnResetCommandList: PVOID,                    // 1
    pub pfnDrawInstanced: PVOID,                       // 2
    pub pfnDrawIndexedInstanced: PVOID,                // 3
    pub pfnDispatch: PVOID,                            // 4
    pub pfnClearUnorderedAccessViewUint: PVOID,        // 5
    pub pfnClearUnorderedAccessViewFloat: PVOID,       // 6
    pub pfnClearRenderTargetView: PVOID,               // 7
    pub pfnClearDepthStencilView: PVOID,               // 8
    pub pfnDiscardResource: PVOID,                     // 9
    pub pfnCopyTextureRegion: PVOID,                   // 10
    pub pfnResourceCopy: PVOID,                        // 11
    pub pfnCopyTiles: PVOID,                           // 12
    pub pfnCopyBufferRegion: PVOID,                    // 13
    pub pfnResourceResolveSubresource: PVOID,          // 14
    pub pfnExecuteBundle: PVOID,                       // 15
    pub pfnExecuteIndirect: PVOID,                     // 16
    pub pfnResourceBarrier: PVOID,                     // 17
    pub pfnBlt: PVOID,                                 // 18
    pub pfnPresent: PVOID,                             // 19
    pub pfnBeginQuery: PVOID,                          // 20
    pub pfnEndQuery: PVOID,                            // 21
    pub pfnResolveQueryData: PVOID,                    // 22
    pub pfnSetPredication: PVOID,                      // 23
    pub pfnIaSetTopology: PVOID,                       // 24
    pub pfnRsSetViewports: PVOID,                      // 25
    pub pfnRsSetScissorRects: PVOID,                   // 26
    pub pfnOmSetBlendFactor: PVOID,                    // 27
    pub pfnOmSetStencilRef: PVOID,                     // 28
    pub pfnSetPipelineState: PVOID,                    // 29
    pub pfnSetDescriptorHeaps: PVOID,                  // 30
    pub pfnSetComputeRootSignature: PVOID,             // 31
    pub pfnSetGraphicsRootSignature: PVOID,            // 32
    pub pfnSetComputeRootDescriptorTable: PVOID,       // 33
    pub pfnSetGraphicsRootDescriptorTable: PVOID,      // 34
    pub pfnSetComputeRoot32BitConstant: PVOID,         // 35
    pub pfnSetGraphicsRoot32BitConstant: PVOID,        // 36
    pub pfnSetComputeRoot32BitConstants: PVOID,        // 37
    pub pfnSetGraphicsRoot32BitConstants: PVOID,       // 38
    pub pfnSetComputeRootConstantBufferView: PVOID,    // 39
    pub pfnSetGraphicsRootConstantBufferView: PVOID,   // 40
    pub pfnSetComputeRootShaderResourceView: PVOID,    // 41
    pub pfnSetGraphicsRootShaderResourceView: PVOID,   // 42
    pub pfnSetComputeRootUnorderedAccessView: PVOID,   // 43
    pub pfnSetGraphicsRootUnorderedAccessView: PVOID,  // 44
    pub pfnIASetIndexBuffer: PVOID,                    // 45
    pub pfnIASetVertexBuffers: PVOID,                  // 46
    pub pfnSOSetTargets: PVOID,                        // 47
    pub pfnOMSetRenderTargets: PVOID,                  // 48
    pub pfnSetMarker: PVOID,                           // 49
    pub pfnClearRootArguments: PVOID,                  // 50
}

// Compile-time x64 ABI layout assertions (mirroring `tools/verify-wddm-abi/verify_d3d12_abi.c`).
#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::size_of;
    assert!(size_of::<D3D12DDIARG_OPENADAPTER>() == 32);
    assert!(size_of::<D3D12DDI_ADAPTERFUNCS>() == 64);
    assert!(size_of::<D3D12DDIARG_GETCAPS>() == 32);
    assert!(size_of::<D3D12DDIARG_CALCPRIVATEDEVICESIZE>() == 12);
    assert!(size_of::<D3D12DDI_CORELAYER_DEVICECALLBACKS_0003>() == 96);
    assert!(size_of::<D3D12DDIARG_CREATEDEVICE_0003>() == 48);
    assert!(size_of::<D3D12DDI_TEXTURE_LAYOUT_CAPS>() == 12);
    assert!(size_of::<D3D12DDI_TEXTURE_LAYOUT_CAPS_0001>() == 16);
    assert!(size_of::<D3D12DDI_MEMORY_ARCHITECTURE_CAPS>() == 12);
    assert!(size_of::<D3D12DDI_ROW_MAJOR_LAYOUT_CAPS>() == 20);
    assert!(size_of::<D3D12DDI_SHADER_CAPS_0003>() == 20);
    assert!(size_of::<D3D12DDI_ARCHITECTURE_INFO_DATA>() == 4);
    assert!(size_of::<D3D12DDI_D3D12_OPTIONS_DATA_0003>() == 28);
    assert!(size_of::<D3D12DDI_GPUVA_CAPS_0004>() == 4);
    assert!(size_of::<D3D12DDI_DEVICE_FUNCS_CORE_0003>() == 712);
    assert!(size_of::<D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001>() == 56);
    assert!(size_of::<D3D12DDI_COMMAND_LIST_FUNCS_3D_0003>() == 408);
    assert!(size_of::<D3D12DDIARG_CREATERESOURCE_0003>() == 72);
    assert!(size_of::<D3D12DDI_RESOURCE_ALLOCATION_INFO>() == 56);
    assert!(size_of::<D3D12DDI_SUBRESOURCE_INFO>() == 32);
    assert!(size_of::<D3D12DDIARG_CREATEHEAP_0001>() == 40);
    assert!(size_of::<D3D12DDIARG_CREATE_COMMAND_LIST_0001>() == 48);
    assert!(size_of::<D3D12DDIARG_CREATE_PIPELINE_STATE_0001>() == 168);
    assert!(size_of::<D3D12DDI_ROOT_SIGNATURE>() == 40);
    assert!(size_of::<D3D12DDI_STATIC_SAMPLER>() == 52);
    assert!(size_of::<D3D12DDIARG_RESOURCE_BARRIER_0003>() == 32);
    assert!(size_of::<D3D12DDIARG_FENCE_OPERATION>() == 24);
    assert!(size_of::<D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002>() == 48);
    assert!(size_of::<D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002>() == 56);
    assert!(size_of::<D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002>() == 32);
    assert!(size_of::<D3D12DDIARG_CREATE_DEPTH_STENCIL_VIEW>() == 32);
    assert!(size_of::<D3D12DDI_ROOT_PARAMETER>() == 32);
    assert!(size_of::<D3D12DDI_PRESENT_0003>() == 1056);
    assert!(size_of::<D3D12DDIARG_PRESENT_0001>() == 72);
};

// Compile-time x86 WoW64 ABI layout assertions (verified against 32-bit WDK 10.0.26100 `d3d12umddi.h`).
#[cfg(target_pointer_width = "32")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<D3D12DDIARG_OPENADAPTER>() == 16);
    assert!(size_of::<D3D12DDI_ADAPTERFUNCS>() == 32);
    assert!(size_of::<D3D12DDIARG_GETCAPS>() == 16);
    assert!(size_of::<D3D12DDIARG_CALCPRIVATEDEVICESIZE>() == 12);
    assert!(size_of::<D3D12DDI_CORELAYER_DEVICECALLBACKS_0003>() == 48);
    assert!(size_of::<D3D12DDIARG_CREATEDEVICE_0003>() == 28);
    assert!(size_of::<D3D12DDI_DEVICE_FUNCS_CORE_0003>() == 356);
    assert!(size_of::<D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001>() == 28);
    assert!(size_of::<D3D12DDI_COMMAND_LIST_FUNCS_3D_0003>() == 204);
    assert!(size_of::<D3D12DDIARG_CREATERESOURCE_0003>() == 72);
    assert!(offset_of!(D3D12DDIARG_CREATERESOURCE_0003, Width) == 24);
    assert!(offset_of!(D3D12DDIARG_CREATERESOURCE_0003, pRowMajorLayout) == 64);
    assert!(size_of::<D3D12DDI_RESOURCE_ALLOCATION_INFO>() == 56);
    assert!(size_of::<D3D12DDI_SUBRESOURCE_INFO>() == 32);
    assert!(size_of::<D3D12DDIARG_CREATEHEAP_0001>() == 40);
    assert!(size_of::<D3D12DDIARG_CREATE_COMMAND_LIST_0001>() == 40);
    assert!(size_of::<D3D12DDIARG_CREATE_PIPELINE_STATE_0001>() == 112);
    assert!(size_of::<D3D12DDI_ROOT_SIGNATURE>() == 20);
    assert!(size_of::<D3D12DDI_STATIC_SAMPLER>() == 52);
    assert!(size_of::<D3D12DDIARG_RESOURCE_BARRIER_0003>() == 24);
    assert!(size_of::<D3D12DDIARG_FENCE_OPERATION>() == 24);
    assert!(size_of::<D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002>() == 40);
    assert!(size_of::<D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002>() == 56);
    assert!(size_of::<D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002>() == 32);
    assert!(size_of::<D3D12DDIARG_CREATE_DEPTH_STENCIL_VIEW>() == 28);
    assert!(size_of::<D3D12DDI_ROOT_PARAMETER>() == 20);
    assert!(size_of::<D3D12DDI_PRESENT_0003>() == 792);
    assert!(offset_of!(D3D12DDI_PRESENT_0003, BroadcastContext) == 16);
    assert!(offset_of!(D3D12DDI_PRESENT_0003, BroadcastSrcAllocation) == 272);
    assert!(offset_of!(D3D12DDI_PRESENT_0003, AddedGpuWork) == 784);
    assert!(size_of::<D3D12DDIARG_PRESENT_0001>() == 48);
    assert!(size_of::<D3D12DDI_HEAP_AND_RESOURCE_SIZES>() == 8);
    assert!(size_of::<D3D12DDI_CPU_DESCRIPTOR_HANDLE>() == 4);
    assert!(size_of::<D3D12DDI_GPU_DESCRIPTOR_HANDLE>() == 8);
    assert!(size_of::<D3D12DDIARG_BUFFER_PLACEMENT>() == 16);
    assert!(size_of::<D3D12DDIARG_PLACED_RESOURCE>() == 8);
};
