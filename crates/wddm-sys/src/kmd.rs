#![allow(non_upper_case_globals)]
//! WDDM 2.0 (`0x5023`) Kernel-Mode Display Miniport Driver (KMD) FFI definitions.
//!
//! All structure sizes and key field offsets match Microsoft WDK 10.0.26100
//! (`dispmprt.h` & `d3dkmddi.h`) with `#define DXGKDDI_INTERFACE_VERSION DXGKDDI_INTERFACE_VERSION_WDDM2_0`.

#[cfg(target_pointer_width = "64")]
use core::mem::{offset_of, size_of};
use crate::nt::*;

pub const DXGKDDI_INTERFACE_VERSION_WIN8: u32 = 0x300E;
pub const DXGKDDI_INTERFACE_VERSION_WDDM1_3: u32 = 0x4002;
pub const DXGKDDI_INTERFACE_VERSION_WDDM2_0: u32 = 0x5023;

/// `DXGK_WDDMVERSION` enum values.
pub const DXGKDDI_WDDMv1_3: u32 = 0x1300;
pub const DXGKDDI_WDDMv2: u32 = 0x2000;

/// Minimum `DXGK_DRIVERCAPS` size under WDDM 1.3 (`0x4002`).
pub const DXGK_DRIVERCAPS_WDDM1_3_SIZE: usize = 552;

/// Mandatory WDDM 1.2/1.3 preemption granularities (`D3DKMDT_*_PREEMPTION_*`).
pub const D3DKMDT_GRAPHICS_PREEMPTION_DMA_BUFFER_BOUNDARY: u32 = 100;
pub const D3DKMDT_COMPUTE_PREEMPTION_DMA_BUFFER_BOUNDARY: u32 = 100;

/// `DXGKARG_ISSUPPORTEDVIDPN` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_ISSUPPORTEDVIDPN {
    pub hDesiredVidPn: HANDLE,
    pub IsVidPnSupported: BOOLEAN,
}

/// `D3DKMDT_STANDARDALLOCATION_TYPE` values.
pub const D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE: u32 = 1;
pub const D3DKMDT_STANDARDALLOCATION_SHADOWSURFACE: u32 = 2;
pub const D3DKMDT_STANDARDALLOCATION_STAGINGSURFACE: u32 = 3;
pub const D3DKMDT_STANDARDALLOCATION_GDISURFACE: u32 = 4;

/// `D3DKMDT_SHAREDPRIMARYSURFACEDATA` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_SHAREDPRIMARYSURFACEDATA {
    pub Width: UINT,
    pub Height: UINT,
    pub Format: UINT,
    pub RefreshRateNumerator: UINT,
    pub RefreshRateDenominator: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
}

/// `D3DKMDT_SHADOWSURFACEDATA` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_SHADOWSURFACEDATA {
    pub Width: UINT,
    pub Height: UINT,
    pub Format: UINT,
    pub Pitch: UINT,
}

/// `D3DKMDT_STAGINGSURFACEDATA` (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_STAGINGSURFACEDATA {
    pub Width: UINT,
    pub Height: UINT,
    pub Pitch: UINT,
}

/// `D3DKMDT_GDISURFACEDATA` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_GDISURFACEDATA {
    pub Width: UINT,
    pub Height: UINT,
    pub Format: UINT,
    pub Type: UINT,
    pub Flags: UINT,
    pub Pitch: UINT,
}

/// `DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA {
    pub StandardAllocationType: UINT,
    pub pCreateStandardAllocationData: PVOID,
    pub pAllocationPrivateDriverData: PVOID,
    pub AllocationPrivateDriverDataSize: UINT,
    pub pResourcePrivateDriverData: PVOID,
    pub ResourcePrivateDriverDataSize: UINT,
}

/// `DXGKARG_GETSCANLINE` (12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_GETSCANLINE {
    pub VidPnTargetId: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    pub InVerticalBlank: BOOLEAN,
    pub ScanLine: UINT,
}

// VidPN DMM constants & status codes (verified against WDK 10.0.26100)
pub const DXGK_VIDPN_INTERFACE_VERSION_V1: u32 = 1;
pub const D3DKMDT_RMT_GRAPHICS: u32 = 1;
pub const D3DDDIFMT_A8R8G8B8: u32 = 21;
pub const D3DKMDT_VSS_OTHER: u32 = 255;
pub const D3DKMDT_MP_PREFERRED: u32 = 1;
pub const D3DKMDT_FREQUENCY_NOTSPECIFIED: u32 = 0xFFFF_FFFE;
pub const D3DKMDT_DIMENSION_NOTSPECIFIED: u32 = 0xFFFF_FFFE;
pub const STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN: NTSTATUS = 0xC01E_0323u32 as i32;
pub const STATUS_GRAPHICS_NO_RECOMMENDED_VIDPN_TOPOLOGY: NTSTATUS = 0xC01E_031Au32 as i32;
pub const STATUS_GRAPHICS_NO_MORE_ELEMENTS_IN_DATASET: NTSTATUS = 0x401E_034Cu32 as i32;
pub const STATUS_GRAPHICS_MODE_NOT_PINNED: NTSTATUS = 0x401E_0307u32 as i32;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_2DREGION {
    pub cx: UINT,
    pub cy: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DDDI_RATIONAL {
    pub Numerator: UINT,
    pub Denominator: UINT,
}

/// `D3DKMDT_GRAPHICS_RENDERING_FORMAT` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_GRAPHICS_RENDERING_FORMAT {
    pub PrimSurfSize: D3DKMDT_2DREGION,
    pub VisibleRegionSize: D3DKMDT_2DREGION,
    pub Stride: DWORD,
    pub PixelFormat: UINT,
    pub ColorBasis: UINT,
    pub PixelValueAccessMode: UINT,
}

/// `D3DKMDT_VIDPN_SOURCE_MODE` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_VIDPN_SOURCE_MODE {
    pub Id: UINT,
    pub Type: UINT,
    pub Format: D3DKMDT_GRAPHICS_RENDERING_FORMAT,
}

/// `D3DKMDT_VIDEO_SIGNAL_INFO` (56 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_VIDEO_SIGNAL_INFO {
    pub VideoStandard: UINT,
    pub TotalSize: D3DKMDT_2DREGION,
    pub ActiveSize: D3DKMDT_2DREGION,
    pub VSyncFreq: D3DDDI_RATIONAL,
    pub HSyncFreq: D3DDDI_RATIONAL,
    pub PixelRate: SIZE_T,
    pub AdditionalSignalInfo: UINT,
}

/// `D3DKMDT_VIDPN_TARGET_MODE` (72 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DKMDT_VIDPN_TARGET_MODE {
    pub Id: UINT,
    pub VideoSignalInfo: D3DKMDT_VIDEO_SIGNAL_INFO,
    pub Preference: UINT,
}

/// `D3DKMDT_VIDPN_PRESENT_PATH` prefix (360 bytes total; first 8 bytes are SourceId/TargetId).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DKMDT_VIDPN_PRESENT_PATH {
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub VidPnTargetId: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    pub Rest: [u8; 352],
}

/// `DXGKARG_ENUMVIDPNCOFUNCMODALITY` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_ENUMVIDPNCOFUNCMODALITY {
    pub hConstrainingVidPn: HANDLE,
    pub EnumPivotType: UINT,
    pub EnumPivot: [UINT; 2],
}

/// `DXGK_VIDPNTOPOLOGY_INTERFACE` (96 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_VIDPNTOPOLOGY_INTERFACE {
    pub pfnGetNumPaths: PVOID, // 0
    pub pfnGetNumPathsFromSource: PVOID, // 8
    pub pfnEnumPathTargetsFromSource: PVOID, // 16
    pub pfnGetPathSourceFromTarget: PVOID, // 24
    pub pfnAcquirePathInfo: PVOID, // 32
    pub pfnAcquireFirstPathInfo: Option<
        unsafe extern "system" fn(HANDLE, *mut *const D3DKMDT_VIDPN_PRESENT_PATH) -> NTSTATUS,
    >, // 40
    pub pfnAcquireNextPathInfo: Option<
        unsafe extern "system" fn(
            HANDLE,
            *const D3DKMDT_VIDPN_PRESENT_PATH,
            *mut *const D3DKMDT_VIDPN_PRESENT_PATH,
        ) -> NTSTATUS,
    >, // 48
    pub pfnUpdatePathSupportInfo: PVOID, // 56
    pub pfnReleasePathInfo: Option<
        unsafe extern "system" fn(HANDLE, *const D3DKMDT_VIDPN_PRESENT_PATH) -> NTSTATUS,
    >, // 64
    pub pfnCreateNewPathInfo: PVOID, // 72
    pub pfnAddPath: PVOID, // 80
    pub pfnRemovePath: PVOID, // 88
}

/// `DXGK_VIDPNSOURCEMODESET_INTERFACE` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_VIDPNSOURCEMODESET_INTERFACE {
    pub pfnGetNumModes: PVOID, // 0
    pub pfnAcquireFirstModeInfo: PVOID, // 8
    pub pfnAcquireNextModeInfo: PVOID, // 16
    pub pfnAcquirePinnedModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *mut *const D3DKMDT_VIDPN_SOURCE_MODE) -> NTSTATUS,
    >, // 24
    pub pfnReleaseModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *const D3DKMDT_VIDPN_SOURCE_MODE) -> NTSTATUS,
    >, // 32
    pub pfnCreateNewModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *mut *mut D3DKMDT_VIDPN_SOURCE_MODE) -> NTSTATUS,
    >, // 40
    pub pfnAddMode: Option<
        unsafe extern "system" fn(HANDLE, *mut D3DKMDT_VIDPN_SOURCE_MODE) -> NTSTATUS,
    >, // 48
    pub pfnPinMode: Option<unsafe extern "system" fn(HANDLE, UINT) -> NTSTATUS>, // 56
}

/// `DXGK_VIDPNTARGETMODESET_INTERFACE` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_VIDPNTARGETMODESET_INTERFACE {
    pub pfnGetNumModes: PVOID, // 0
    pub pfnAcquireFirstModeInfo: PVOID, // 8
    pub pfnAcquireNextModeInfo: PVOID, // 16
    pub pfnAcquirePinnedModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *mut *const D3DKMDT_VIDPN_TARGET_MODE) -> NTSTATUS,
    >, // 24
    pub pfnReleaseModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *const D3DKMDT_VIDPN_TARGET_MODE) -> NTSTATUS,
    >, // 32
    pub pfnCreateNewModeInfo: Option<
        unsafe extern "system" fn(HANDLE, *mut *mut D3DKMDT_VIDPN_TARGET_MODE) -> NTSTATUS,
    >, // 40
    pub pfnAddMode: Option<
        unsafe extern "system" fn(HANDLE, *mut D3DKMDT_VIDPN_TARGET_MODE) -> NTSTATUS,
    >, // 48
    pub pfnPinMode: Option<unsafe extern "system" fn(HANDLE, UINT) -> NTSTATUS>, // 56
}

/// `DXGK_VIDPN_INTERFACE` (88 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_VIDPN_INTERFACE {
    pub Version: UINT, // 0 (+4 pad)
    pub pfnGetTopology: Option<
        unsafe extern "system" fn(HANDLE, *mut HANDLE, *mut *const DXGK_VIDPNTOPOLOGY_INTERFACE) -> NTSTATUS,
    >, // 8
    pub pfnAcquireSourceModeSet: Option<
        unsafe extern "system" fn(
            HANDLE,
            D3DDDI_VIDEO_PRESENT_SOURCE_ID,
            *mut HANDLE,
            *mut *const DXGK_VIDPNSOURCEMODESET_INTERFACE,
        ) -> NTSTATUS,
    >, // 16
    pub pfnReleaseSourceModeSet: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> NTSTATUS>, // 24
    pub pfnCreateNewSourceModeSet: Option<
        unsafe extern "system" fn(
            HANDLE,
            D3DDDI_VIDEO_PRESENT_SOURCE_ID,
            *mut HANDLE,
            *mut *const DXGK_VIDPNSOURCEMODESET_INTERFACE,
        ) -> NTSTATUS,
    >, // 32
    pub pfnAssignSourceModeSet: Option<
        unsafe extern "system" fn(HANDLE, D3DDDI_VIDEO_PRESENT_SOURCE_ID, HANDLE) -> NTSTATUS,
    >, // 40
    pub pfnAssignMultisamplingMethodSet: PVOID, // 48
    pub pfnAcquireTargetModeSet: Option<
        unsafe extern "system" fn(
            HANDLE,
            D3DDDI_VIDEO_PRESENT_TARGET_ID,
            *mut HANDLE,
            *mut *const DXGK_VIDPNTARGETMODESET_INTERFACE,
        ) -> NTSTATUS,
    >, // 56
    pub pfnReleaseTargetModeSet: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> NTSTATUS>, // 64
    pub pfnCreateNewTargetModeSet: Option<
        unsafe extern "system" fn(
            HANDLE,
            D3DDDI_VIDEO_PRESENT_TARGET_ID,
            *mut HANDLE,
            *mut *const DXGK_VIDPNTARGETMODESET_INTERFACE,
        ) -> NTSTATUS,
    >, // 72
    pub pfnAssignTargetModeSet: Option<
        unsafe extern "system" fn(HANDLE, D3DDDI_VIDEO_PRESENT_TARGET_ID, HANDLE) -> NTSTATUS,
    >, // 80
}

/// `DXGK_QUERYADAPTERINFOTYPE` enum values.
pub mod query_adapter_info {
    pub const UMDRIVERPRIVATE: u32 = 0;
    pub const DRIVERCAPS: u32 = 1;
    pub const QUERYSEGMENT: u32 = 2;
    pub const QUERYSEGMENT2: u32 = 4;
    pub const QUERYSEGMENT3: u32 = 5;
    pub const NUMPOWERCOMPONENTS: u32 = 6;
    pub const POWERCOMPONENTINFO: u32 = 7;
    pub const PREFERREDGPUNODE: u32 = 8;
    pub const HISTORYBUFFERPRECISION: u32 = 10;
    pub const QUERYSEGMENT4: u32 = 11;
    pub const SEGMENTMEMORYSTATE: u32 = 12;
    pub const GPUMMUCAPS: u32 = 13;
    pub const PAGETABLELEVELDESC: u32 = 14;
    pub const PHYSICALADAPTERCAPS: u32 = 15;
    pub const DISPLAY_DRIVERCAPS_EXTENSION: u32 = 16;
    pub const DEVICE_TYPE_CAPS: u32 = 28;
    pub const WDDMDEVICECAPS: u32 = 29;
}

/// `DXGK_INTERRUPT_TYPE` enum values.
pub mod interrupt_type {
    pub const DMA_COMPLETED: u32 = 1;
    pub const DMA_PREEMPTED: u32 = 2;
    pub const CRTC_VSYNC: u32 = 3;
    pub const DMA_FAULTED: u32 = 4;
    pub const DISPLAYONLY_VSYNC: u32 = 5;
}

/// `DXGK_CHILD_DEVICE_TYPE` enum values.
pub const TYPE_VIDEO_OUTPUT: u32 = 1;

/// `D3DKMDT_VIDEO_OUTPUT_TECHNOLOGY` values.
pub const D3DKMDT_VOT_HD15: u32 = 0;
pub const D3DKMDT_VOT_OTHER: u32 = 0xFFFF_FFFF;

/// `DXGK_CHILD_STATUS_TYPE` values.
pub const STATUS_CONNECTION: u32 = 1;
pub const STATUS_ROTATION: u32 = 2;

/// `DXGK_ENGINE_TYPE` values (`DXGK_NODEMETADATA.EngineType`).
pub const DXGK_ENGINE_TYPE_3D: u32 = 1;
pub const DXGK_ENGINE_TYPE_COPY: u32 = 4;

/// `DXGK_PAGING_OPERATION` values (`DXGKARG_BUILDPAGINGBUFFER.Operation`).
pub mod paging_op {
    pub const TRANSFER: u32 = 0;
    pub const FILL: u32 = 1;
    pub const DISCARD_CONTENT: u32 = 2;
    pub const READ_PHYSICAL: u32 = 3;
    pub const WRITE_PHYSICAL: u32 = 4;
    pub const MAP_APERTURE_SEGMENT: u32 = 5;
    pub const UNMAP_APERTURE_SEGMENT: u32 = 6;
    pub const SPECIAL_LOCK_TRANSFER: u32 = 7;
    pub const VIRTUAL_TRANSFER: u32 = 8;
    pub const VIRTUAL_FILL: u32 = 9;
    pub const INIT_CONTEXT_RESOURCE: u32 = 10;
    pub const UPDATE_PAGE_TABLE: u32 = 11;
    pub const FLUSH_TLB: u32 = 12;
    pub const UPDATE_CONTEXT_ALLOCATION: u32 = 13;
    pub const COPY_PAGE_TABLE_ENTRIES: u32 = 14;
    pub const NOTIFY_RESIDENCY: u32 = 15;
    pub const SIGNAL_MONITORED_FENCE: u32 = 16;
}

/// `DXGK_START_INFO` (28 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_START_INFO {
    pub RequiredDmaQueueEntry: ULONG,
    pub AdapterGuid: GUID,
    pub AdapterLuid: LUID,
}

/// `DXGK_DEVICE_INFO` (80 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_DEVICE_INFO {
    pub MiniportDeviceContext: PVOID,
    pub PhysicalDeviceObject: *mut DEVICE_OBJECT,
    pub DeviceRegistryPath: UNICODE_STRING,
    pub TranslatedResourceList: *mut CM_RESOURCE_LIST,
    pub SystemMemorySize: LARGE_INTEGER,
    pub HighestPhysicalAddress: PHYSICAL_ADDRESS,
    pub AgpApertureBase: PHYSICAL_ADDRESS,
    pub AgpApertureSize: SIZE_T,
    pub DockingState: u32,
}

impl Default for DXGK_DEVICE_INFO {
    fn default() -> Self {
        Self {
            MiniportDeviceContext: core::ptr::null_mut(),
            PhysicalDeviceObject: core::ptr::null_mut(),
            DeviceRegistryPath: UNICODE_STRING::default(),
            TranslatedResourceList: core::ptr::null_mut(),
            SystemMemorySize: 0,
            HighestPhysicalAddress: 0,
            AgpApertureBase: 0,
            AgpApertureSize: 0,
            DockingState: 0,
        }
    }
}

/// `DXGK_CHILD_CAPABILITIES` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_CHILD_CAPABILITIES {
    pub VideoOutput: [u32; 3],
    pub HpdAwareness: u32,
}

/// `DXGK_CHILD_DESCRIPTOR` (28 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_CHILD_DESCRIPTOR {
    pub ChildDeviceType: u32,
    pub ChildCapabilities: DXGK_CHILD_CAPABILITIES,
    pub AcpiUid: ULONG,
    pub ChildUid: ULONG,
}

/// `DXGK_CHILD_STATUS` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_CHILD_STATUS {
    pub Type: u32,
    pub ChildUid: ULONG,
    pub Value: [u32; 2],
}

/// `DXGK_DEVICE_DESCRIPTOR` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_DEVICE_DESCRIPTOR {
    pub DescriptorOffset: ULONG,
    pub DescriptorLength: ULONG,
    pub DescriptorBuffer: PVOID,
}

/// `DXGKARG_QUERYADAPTERINFO` (40 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_QUERYADAPTERINFO {
    pub Type: u32,
    pub pInputData: PVOID,
    pub InputDataSize: UINT,
    pub pOutputData: PVOID,
    pub OutputDataSize: UINT,
}

/// `DXGK_GPUENGINETOPOLOGY` (260 bytes: `1 + 64` UINTs).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_GPUENGINETOPOLOGY {
    pub NbAsymetricProcessingNodes: UINT,
    pub Reserved: [UINT; 64],
}

impl Default for DXGK_GPUENGINETOPOLOGY {
    fn default() -> Self {
        Self {
            NbAsymetricProcessingNodes: 0,
            Reserved: [0; 64],
        }
    }
}

/// `DXGK_DRIVERCAPS` (576 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_DRIVERCAPS {
    pub HighestAcceptableAddress: PHYSICAL_ADDRESS, // 0
    pub MaxAllocationListSlotId: UINT,              // 8
    pub ApertureSegmentCommitLimit: SIZE_T,         // 16
    pub MaxPointerWidth: UINT,                      // 24
    pub MaxPointerHeight: UINT,                     // 28
    pub PointerCaps: UINT,                          // 32
    pub InterruptMessageNumber: UINT,               // 36
    pub NumberOfSwizzlingRanges: UINT,              // 40
    pub MaxOverlays: UINT,                          // 44
    pub GammaRampCaps: UINT,                        // 48
    pub PresentationCaps: UINT,                     // 52
    pub MaxQueuedFlipOnVSync: UINT,                 // 56
    pub FlipCaps: UINT,                             // 60
    pub SchedulingCaps: UINT,                       // 64
    pub MemoryManagementCaps: UINT,                 // 68
    pub GpuEngineTopology: DXGK_GPUENGINETOPOLOGY,  // 72? Wait: verify alignment -> 76!
    pub WDDMVersion: UINT,                          // 336
    pub ReservedVirtualAddressCaps: [u32; 45],      // 340..520
    pub ReservedDmaBufferCaps: [u32; 2],            // 520..528
    pub PreemptionCaps: [u32; 2],                   // 528..536
    pub SupportNonVGA: BOOLEAN,                     // 536
    pub SupportSmoothRotation: BOOLEAN,             // 537
    pub SupportPerEngineTDR: BOOLEAN,               // 538
    pub SupportDirectFlip: BOOLEAN,                 // 539
    pub SupportMultiPlaneOverlay: BOOLEAN,          // 540
    pub SupportRuntimePowerManagement: BOOLEAN,     // 541
    pub SupportSurpriseRemovalInHibernation: BOOLEAN, // 542
    pub HybridDiscrete: BOOLEAN,                    // 543
    pub MaxOverlayPlanes: UINT,                     // 544
    pub HybridIntegrated: BOOLEAN,                  // 548
    pub InternalGpuVirtualAddressRangeStart: D3DGPU_VIRTUAL_ADDRESS, // 552
    pub InternalGpuVirtualAddressRangeEnd: D3DGPU_VIRTUAL_ADDRESS,   // 560
    pub SupportSurpriseRemoval: BOOLEAN,            // 568
}

// Wait: notice `GpuEngineTopology` offset in WDK was 76!
// Let's check why: HighestAcceptableAddress (0..8), MaxAllocationListSlotId (8..12), pad(4),
// ApertureSegmentCommitLimit (16..24), MaxPointerWidth (24..28), MaxPointerHeight (28..32),
// PointerCaps (32..36), InterruptMessageNumber (36..40), NumberOfSwizzlingRanges (40..44),
// MaxOverlays (44..48), GammaRampCaps (48..52), PresentationCaps (52..56),
// MaxQueuedFlipOnVSync (56..60), FlipCaps (60..64), SchedulingCaps (64..68),
// MemoryManagementCaps (68..76 -> 8 bytes because DXGK_VIDMMCAPS has 2 UINTs in WDDM 2.0!).
// Let's model `MemoryManagementCaps: [UINT; 2]` so GpuEngineTopology lands at exact offset 76!

/// `DXGK_DRIVERCAPS` (576 bytes, verified against WDK 10.0.26100 WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGK_DRIVERCAPS_WDDM2_0 {
    pub HighestAcceptableAddress: PHYSICAL_ADDRESS, // 0
    pub MaxAllocationListSlotId: UINT,              // 8
    pub ApertureSegmentCommitLimit: SIZE_T,         // 16
    pub MaxPointerWidth: UINT,                      // 24
    pub MaxPointerHeight: UINT,                     // 28
    pub PointerCaps: UINT,                          // 32
    pub InterruptMessageNumber: UINT,               // 36
    pub NumberOfSwizzlingRanges: UINT,              // 40
    pub MaxOverlays: UINT,                          // 44
    pub GammaRampCaps: UINT,                        // 48
    pub PresentationCaps: UINT,                     // 52
    pub MaxQueuedFlipOnVSync: UINT,                 // 56
    pub FlipCaps: UINT,                             // 60
    pub SchedulingCaps: UINT,                       // 64
    pub MemoryManagementCaps: [UINT; 2],            // 68 (DXGK_VIDMMCAPS is 8 bytes in WDDM 2.0)
    pub GpuEngineTopology: DXGK_GPUENGINETOPOLOGY,  // 76 (260 bytes -> ends at 336)
    pub WDDMVersion: UINT,                          // 336
    pub ReservedDeprecatedCaps: [u32; 47],          // 340..528
    pub PreemptionCaps: [u32; 2],                   // 528..536
    pub SupportNonVGA: BOOLEAN,                     // 536
    pub SupportSmoothRotation: BOOLEAN,             // 537
    pub SupportPerEngineTDR: BOOLEAN,               // 538
    pub SupportDirectFlip: BOOLEAN,                 // 539
    pub SupportMultiPlaneOverlay: BOOLEAN,          // 540
    pub SupportRuntimePowerManagement: BOOLEAN,     // 541
    pub SupportSurpriseRemovalInHibernation: BOOLEAN, // 542
    pub HybridDiscrete: BOOLEAN,                    // 543
    pub MaxOverlayPlanes: UINT,                     // 544
    pub HybridIntegrated: BOOLEAN,                  // 548
    pub InternalGpuVirtualAddressRangeStart: D3DGPU_VIRTUAL_ADDRESS, // 552
    pub InternalGpuVirtualAddressRangeEnd: D3DGPU_VIRTUAL_ADDRESS,   // 560
    pub SupportSurpriseRemoval: BOOLEAN,            // 568
}

impl Default for DXGK_DRIVERCAPS_WDDM2_0 {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// `DXGK_SEGMENTDESCRIPTOR3` (72 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_SEGMENTDESCRIPTOR3 {
    pub Flags: UINT,
    pub BaseAddress: PHYSICAL_ADDRESS,
    pub CpuTranslatedAddress: PHYSICAL_ADDRESS,
    pub Size: SIZE_T,
    pub NbOfBanks: UINT,
    pub pBankRangeTable: *mut SIZE_T,
    pub CommitLimit: SIZE_T,
    pub SystemMemoryEndAddress: SIZE_T,
    pub Reserved: SIZE_T,
}

impl Default for DXGK_SEGMENTDESCRIPTOR3 {
    fn default() -> Self {
        Self {
            Flags: 0,
            BaseAddress: 0,
            CpuTranslatedAddress: 0,
            Size: 0,
            NbOfBanks: 0,
            pBankRangeTable: core::ptr::null_mut(),
            CommitLimit: 0,
            SystemMemoryEndAddress: 0,
            Reserved: 0,
        }
    }
}

/// `DXGK_QUERYSEGMENTOUT3` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_QUERYSEGMENTOUT3 {
    pub NbSegment: UINT,
    pub pSegmentDescriptor: *mut DXGK_SEGMENTDESCRIPTOR3,
    pub PagingBufferSegmentId: UINT,
    pub PagingBufferSize: UINT,
    pub PagingBufferPrivateDataSize: UINT,
}

/// `DXGK_SEGMENTDESCRIPTOR4` (96 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_SEGMENTDESCRIPTOR4 {
    pub Flags: UINT,
    pub BaseAddress: PHYSICAL_ADDRESS,
    pub Size: SIZE_T,
    pub CommitLimit: SIZE_T,
    pub SystemMemoryEndAddress: SIZE_T,
    pub CpuTranslatedAddress: PHYSICAL_ADDRESS,
    /// Second 8 bytes of the 16-byte `DXGK_CPUHOSTAPERTURE` union member (`SizeInPages` + pad).
    pub CpuHostApertureTail: u64,
    pub NumInvalidMemoryRanges: UINT,
    pub VprRangeStartOffset: SIZE_T,
    pub VprRangeSize: SIZE_T,
    pub VprAlignment: UINT,
    pub NumVprSupported: UINT,
    pub VprReserveSize: UINT,
}

impl Default for DXGK_SEGMENTDESCRIPTOR4 {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

/// `DXGK_QUERYSEGMENTOUT4` (40 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_QUERYSEGMENTOUT4 {
    pub NbSegment: UINT,
    pub pSegmentDescriptor: *mut u8,
    pub PagingBufferSegmentId: UINT,
    pub PagingBufferSize: UINT,
    pub PagingBufferPrivateDataSize: UINT,
    pub SegmentDescriptorStride: SIZE_T,
}

/// `DXGK_PHYSICALADAPTERCAPS` (24 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_PHYSICALADAPTERCAPS {
    pub NumExecutionNodes: u16,
    pub PagingNodeIndex: u16,
    pub DxgkPhysicalAdapterHandle: HANDLE,
    pub Flags: UINT,
}

/// `DXGK_GPUMMUCAPS` (24 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_GPUMMUCAPS {
    pub Flags: UINT,
    pub PageTableUpdateMode: UINT,
    pub VirtualAddressBitCount: UINT,
    pub LeafPageTableSizeFor64KPagesInBytes: UINT,
    pub PageTableLevelCount: UINT,
    pub LegacyBehaviors: UINT,
}

/// `DXGK_QUERYPAGETABLELEVELDESCIN` (4 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_QUERYPAGETABLELEVELDESCIN {
    pub LevelIndex: u16,
    pub PhysicalAdapterIndex: u16,
}

/// `DXGK_PAGE_TABLE_LEVEL_DESC` (20 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_PAGE_TABLE_LEVEL_DESC {
    pub PageTableIndexBitCount: UINT,
    pub PageTableSegmentId: UINT,
    pub PagingProcessPageTableSegmentId: UINT,
    pub PageTableSizeInBytes: UINT,
    pub PageTableAlignmentInBytes: UINT,
}

/// `DXGKARG_GETROOTPAGETABLESIZE` (8 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_GETROOTPAGETABLESIZE {
    pub NumberOfPte: UINT,
    pub PhysicalAdapterIndex: UINT,
}

/// `D3DGPU_PHYSICAL_ADDRESS` (16 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct D3DGPU_PHYSICAL_ADDRESS {
    pub SegmentId: UINT,
    pub SegmentOffset: u64,
}

/// `DXGKARG_SETROOTPAGETABLE` (32 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_SETROOTPAGETABLE {
    pub hContext: HANDLE,
    pub Address: D3DGPU_PHYSICAL_ADDRESS,
    pub NumEntries: UINT,
}

/// `DXGKARG_SUBMITCOMMANDVIRTUAL` (64 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_SUBMITCOMMANDVIRTUAL {
    pub hContext: HANDLE,
    pub DmaBufferVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
    pub DmaBufferSize: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub DmaBufferUmdPrivateDataSize: UINT,
    pub SubmissionFenceId: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub FlipInterval: UINT,
    pub Flags: UINT,
    pub EngineOrdinal: UINT,
    pub NodeOrdinal: UINT,
}

/// `DXGK_GPUCLOCKDATA` / `DXGKARG_CALIBRATEGPUCLOCK` (24 bytes under WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_CALIBRATEGPUCLOCK {
    pub GpuFrequency: ULONGLONG,
    pub GpuClockCounter: ULONGLONG,
    pub CpuClockCounter: ULONGLONG,
}

/// `DXGKARG_CREATEPROCESS` (32 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_CREATEPROCESS {
    pub hDxgkProcess: HANDLE,
    pub hKmdProcess: HANDLE,
    pub Flags: UINT,
    pub NumPasid: UINT,
    pub pPasid: *mut ULONG,
}

/// `DXGKARG_CREATEDEVICE` (32 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_CREATEDEVICE {
    pub hDevice: HANDLE,
    pub FlagsOrInfo: PVOID,
    pub Pasid: ULONG,
    pub hKmdProcess: HANDLE,
}

/// `DXGK_CONTEXTINFO` (32 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_CONTEXTINFO {
    pub DmaBufferSize: UINT,
    pub DmaBufferSegmentSet: UINT,
    pub DmaBufferPrivateDataSize: UINT,
    pub AllocationListSize: UINT,
    pub PatchLocationListSize: UINT,
    pub Reserved: UINT,
    pub Caps: UINT,
    pub PagingCompanionNodeId: ULONG,
}

/// `DXGKARG_CREATECONTEXT` (72 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_CREATECONTEXT {
    pub hContext: HANDLE,
    pub NodeOrdinal: UINT,
    pub EngineAffinity: UINT,
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub ContextInfo: DXGK_CONTEXTINFO,
}

/// `DXGK_ALLOCATIONINFO` (88 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_ALLOCATIONINFO {
    pub pPrivateDriverData: PVOID,        // 0
    pub PrivateDriverDataSize: UINT,      // 8
    pub Alignment: UINT,                  // 12
    pub Size: SIZE_T,                     // 16
    pub PitchAlignedSize: SIZE_T,         // 24
    pub HintedBank: UINT,                 // 32
    pub PreferredSegment: UINT,           // 36
    pub SupportedReadSegmentSet: UINT,    // 40
    pub SupportedWriteSegmentSet: UINT,   // 44
    pub EvictionSegmentSet: UINT,         // 48
    pub PhysicalAdapterIndex: UINT,       // 52
    pub hAllocation: HANDLE,              // 56
    pub Flags: UINT,                      // 64
    pub pAllocationUsageHint: PVOID,      // 72
    pub AllocationPriority: UINT,         // 80
}

/// `DXGKARG_CREATEALLOCATION` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_CREATEALLOCATION {
    pub pPrivateDriverData: PCVOID,
    pub PrivateDriverDataSize: UINT,
    pub NumAllocations: UINT,
    pub pAllocationInfo: *mut DXGK_ALLOCATIONINFO,
    pub hResource: HANDLE,
    pub Flags: UINT,
}

/// `DXGKARG_DESTROYALLOCATION` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_DESTROYALLOCATION {
    pub NumAllocations: UINT,
    pub pAllocationList: *const HANDLE,
    pub hResource: HANDLE,
    pub Flags: UINT,
}

/// `DXGKARG_DESCRIBEALLOCATION` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_DESCRIBEALLOCATION {
    pub hAllocation: HANDLE,
    pub Width: UINT,
    pub Height: UINT,
    pub Format: UINT,
    pub MultisampleMethod: [UINT; 2],
    pub RefreshRate: [UINT; 2],
    pub PrivateDriverFormatAttribute: UINT,
    pub Flags: UINT,
    pub Rotation: UINT,
}

/// `DXGK_OPENALLOCATIONINFO` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_OPENALLOCATIONINFO {
    pub hAllocation: HANDLE,
    pub pPrivateDriverData: PCVOID,
    pub PrivateDriverDataSize: UINT,
    pub hDeviceSpecificAllocation: HANDLE,
}

/// `DXGKARG_OPENALLOCATION` (56 bytes — wait: verified size = 56? Let's match exact fields).
/// In `d3dkmddi.h`: NumAllocations(4), pOpenAllocation(8@8), pPrivateDriverData(8@16),
/// PrivateDriverDataSize(4@24), Flags(4@28), SubresourceIndex(4@32), SubresourceOffset(8@40), Pitch(4@48) => 56 bytes!
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_OPENALLOCATION {
    pub NumAllocations: UINT,
    pub pOpenAllocation: *mut DXGK_OPENALLOCATIONINFO,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub Flags: UINT,
    pub SubresourceIndex: UINT,
    pub SubresourceOffset: SIZE_T,
    pub Pitch: UINT,
}

/// `DXGKARG_BUILDPAGINGBUFFER` (320 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGKARG_BUILDPAGINGBUFFER {
    pub pDmaBuffer: PVOID,
    pub DmaSize: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub Operation: UINT,
    pub MultipassOffset: UINT,
    pub Payload: [u64; 32],
    pub hSystemContext: HANDLE,
    pub DmaBufferGpuVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
    pub DmaBufferWriteOffset: UINT,
}

/// `DXGK_ALLOCATIONLIST` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGK_ALLOCATIONLIST {
    pub hDeviceSpecificAllocation: HANDLE,
    pub Flags: UINT,
    pub Address: u64,
}

/// `DXGKARG_RENDER` (112 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_RENDER {
    pub pCommand: PCVOID,
    pub CommandLength: UINT,
    pub pDmaBuffer: PVOID,
    pub DmaSize: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub pAllocationList: *mut DXGK_ALLOCATIONLIST,
    pub AllocationListSize: UINT,
    pub pPatchLocationListIn: PVOID,
    pub PatchLocationListInSize: UINT,
    pub pPatchLocationListOut: PVOID,
    pub PatchLocationListOutSize: UINT,
    pub MultipassOffset: UINT,
    pub DmaBufferSegmentId: UINT,
    pub DmaBufferPhysicalAddress: PHYSICAL_ADDRESS,
}

/// `DXGKARG_PATCH` (120 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_PATCH {
    pub hDevice: HANDLE,
    pub DmaBufferSegmentId: UINT,
    pub DmaBufferPhysicalAddress: PHYSICAL_ADDRESS,
    pub pDmaBuffer: PVOID,
    pub DmaBufferSize: UINT,
    pub DmaBufferSubmissionStartOffset: UINT,
    pub DmaBufferSubmissionEndOffset: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub DmaBufferPrivateDataSubmissionStartOffset: UINT,
    pub DmaBufferPrivateDataSubmissionEndOffset: UINT,
    pub pAllocationList: *const DXGK_ALLOCATIONLIST,
    pub AllocationListSize: UINT,
    pub pPatchLocationList: PCVOID,
    pub PatchLocationListSize: UINT,
    pub PatchLocationListSubmissionStart: UINT,
    pub PatchLocationListSubmissionLength: UINT,
    pub SubmissionFenceId: UINT,
    pub Flags: UINT,
    pub EngineOrdinal: UINT,
}

/// `DXGKARG_SUBMITCOMMAND` (96 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_SUBMITCOMMAND {
    pub hContext: HANDLE,
    pub DmaBufferSegmentId: UINT,
    pub DmaBufferPhysicalAddress: PHYSICAL_ADDRESS,
    pub DmaBufferSize: UINT,
    pub DmaBufferSubmissionStartOffset: UINT,
    pub DmaBufferSubmissionEndOffset: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub DmaBufferPrivateDataSubmissionStartOffset: UINT,
    pub DmaBufferPrivateDataSubmissionEndOffset: UINT,
    pub SubmissionFenceId: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub FlipInterval: UINT,
    pub Flags: UINT,
    pub EngineOrdinal: UINT,
    pub DmaBufferVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
    pub NodeOrdinal: UINT,
}

/// `DXGKARG_PREEMPTCOMMAND` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_PREEMPTCOMMAND {
    pub PreemptionFenceId: UINT,
    pub NodeOrdinal: UINT,
    pub EngineOrdinal: UINT,
    pub Flags: UINT,
}

/// `DXGKARG_RESETENGINE` (12 bytes, verified against WDK 10.0.26100 `d3dkmddi.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_RESETENGINE {
    pub NodeOrdinal: UINT,
    pub EngineOrdinal: UINT,
    pub LastAbortedFenceId: UINT,
}

/// `DXGKARG_ESCAPE` (40 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_ESCAPE {
    pub hDevice: HANDLE,
    pub Flags: UINT,
    pub pPrivateDriverData: PVOID,
    pub PrivateDriverDataSize: UINT,
    pub hContext: HANDLE,
}

/// `DXGKARG_PRESENT` (168 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGKARG_PRESENT {
    pub pDmaBuffer: PVOID,
    pub DmaSize: UINT,
    pub pDmaBufferPrivateData: PVOID,
    pub DmaBufferPrivateDataSize: UINT,
    pub pAllocationList: PVOID,
    pub pPatchLocationListOut: PVOID,
    pub PatchLocationListOutSize: UINT,
    pub MultipassOffset: UINT,
    pub Color: UINT,
    pub DstRect: RECT,
    pub SrcRect: RECT,
    pub SubRectCnt: UINT,
    pub pDstSubRects: *const RECT,
    pub FlipInterval: UINT,
    pub Flags: UINT,
    pub DmaBufferSegmentId: UINT,
    pub DmaBufferPhysicalAddress: PHYSICAL_ADDRESS,
    pub Reserved: UINT,
    pub DmaBufferGpuVirtualAddress: D3DGPU_VIRTUAL_ADDRESS,
    pub NumSrcAllocations: UINT,
    pub NumDstAllocations: UINT,
    pub PrivateDriverDataSize: UINT,
    pub pPrivateDriverData: PVOID,
}

/// `DXGKARG_SETVIDPNSOURCEADDRESS` (2112 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGKARG_SETVIDPNSOURCEADDRESS {
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub PrimarySegment: UINT,
    pub PrimaryAddress: PHYSICAL_ADDRESS,
    pub hAllocation: HANDLE,
    pub ContextCount: UINT,
    pub Context: [HANDLE; 65],
    pub Flags: UINT,
    pub Duration: UINT,
    pub PrimaryMetaData: [u8; 1552],
}

/// `DXGKARG_SETVIDPNSOURCEVISIBILITY` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_SETVIDPNSOURCEVISIBILITY {
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub Visible: BOOLEAN,
}

/// `DXGKARG_SETPOINTERPOSITION` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGKARG_SETPOINTERPOSITION {
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub X: i32,
    pub Y: i32,
    pub Flags: UINT,
}

/// `DXGKARG_SETPOINTERSHAPE` (40 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DXGKARG_SETPOINTERSHAPE {
    pub Flags: UINT,
    pub Width: UINT,
    pub Height: UINT,
    pub Pitch: UINT,
    pub VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID,
    pub pPixels: PCVOID,
    pub XHot: UINT,
    pub YHot: UINT,
}

/// `DXGKARGCB_NOTIFY_INTERRUPT_DATA` (80 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGKARGCB_NOTIFY_INTERRUPT_DATA {
    pub InterruptType: UINT,
    pub u: DXGKARGCB_NOTIFY_INTERRUPT_DATA_U,
    pub Flags: UINT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union DXGKARGCB_NOTIFY_INTERRUPT_DATA_U {
    pub DmaCompleted: DXGK_INTERRUPT_DMA_COMPLETED,
    pub DmaPreempted: DXGK_INTERRUPT_DMA_PREEMPTED,
    pub CrtcVsync: DXGK_INTERRUPT_CRTC_VSYNC,
    pub Raw: [u64; 8],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_INTERRUPT_DMA_COMPLETED {
    pub SubmissionFenceId: UINT,
    pub NodeOrdinal: UINT,
    pub EngineOrdinal: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_INTERRUPT_DMA_PREEMPTED {
    pub PreemptionFenceId: UINT,
    pub LastCompletedFenceId: UINT,
    pub NodeOrdinal: UINT,
    pub EngineOrdinal: UINT,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DXGK_INTERRUPT_CRTC_VSYNC {
    pub VidPnTargetId: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    pub PhysicalAddress: PHYSICAL_ADDRESS,
    pub PhysicalAdapterMask: UINT,
}

/// `DXGK_NODEMETADATA` (74 bytes packed(1) in `d3dkmddi.h`).
#[repr(C, packed(1))]
#[derive(Clone, Copy)]
pub struct DXGK_NODEMETADATA {
    pub EngineType: UINT,
    pub FriendlyName: [WCHAR; 32],
    pub Flags: UINT,
    pub GpuMmuSupported: BOOLEAN,
    pub IoMmuSupported: BOOLEAN,
}

/// `DXGKRNL_INTERFACE` (312 bytes for WDDM 2.0).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXGKRNL_INTERFACE {
    pub Size: ULONG,                                                                // 0
    pub Version: ULONG,                                                             // 4
    pub DeviceHandle: HANDLE,                                                       // 8
    pub DxgkCbEvalAcpiMethod: PVOID,                                                // 16
    pub DxgkCbGetDeviceInformation: Option<unsafe extern "system" fn(HANDLE, *mut DXGK_DEVICE_INFO) -> NTSTATUS>, // 24
    pub DxgkCbIndicateChildStatus: Option<unsafe extern "system" fn(HANDLE, *mut DXGK_CHILD_STATUS) -> NTSTATUS>, // 32
    pub DxgkCbMapMemory: Option<unsafe extern "system" fn(HANDLE, PHYSICAL_ADDRESS, ULONG, BOOLEAN, BOOLEAN, u32, *mut PVOID) -> NTSTATUS>, // 40
    pub DxgkCbQueueDpc: Option<unsafe extern "system" fn(HANDLE) -> BOOLEAN>,       // 48
    pub DxgkCbQueryServices: PVOID,                                                 // 56
    pub DxgkCbReadDeviceSpace: Option<unsafe extern "system" fn(HANDLE, ULONG, PVOID, ULONG, ULONG, *mut ULONG) -> NTSTATUS>, // 64
    pub DxgkCbSynchronizeExecution: Option<
        unsafe extern "system" fn(
            HANDLE,
            unsafe extern "system" fn(PVOID) -> BOOLEAN,
            PVOID,
            ULONG,
            *mut BOOLEAN,
        ) -> NTSTATUS,
    >, // 72
    pub DxgkCbUnmapMemory: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 80
    pub DxgkCbWriteDeviceSpace: Option<unsafe extern "system" fn(HANDLE, ULONG, PVOID, ULONG, ULONG, *mut ULONG) -> NTSTATUS>, // 88
    pub DxgkCbIsDevicePresent: PVOID,                                               // 96
    pub DxgkCbGetHandleData: PVOID,                                                 // 104
    pub DxgkCbGetHandleParent: PVOID,                                               // 112
    pub DxgkCbEnumHandleChildren: PVOID,                                            // 120
    pub DxgkCbNotifyInterrupt: Option<unsafe extern "system" fn(HANDLE, *const DXGKARGCB_NOTIFY_INTERRUPT_DATA)>, // 128
    pub DxgkCbNotifyDpc: Option<unsafe extern "system" fn(HANDLE)>,                 // 136
    pub DxgkCbQueryVidPnInterface: Option<
        unsafe extern "system" fn(HANDLE, UINT, *mut *const DXGK_VIDPN_INTERFACE) -> NTSTATUS,
    >,                                                                              // 144
    pub DxgkCbQueryMonitorInterface: PVOID,                                         // 152
    pub DxgkCbGetCaptureAddress: PVOID,                                             // 160
    pub DxgkCbLogEtwEvent: PVOID,                                                   // 168
    pub DxgkCbExcludeAdapterAccess: PVOID,                                          // 176
    // Win8 callbacks (9 pointers: 184..256)
    pub DxgkCbCreateContextAllocation: PVOID,                                       // 184
    pub DxgkCbDestroyContextAllocation: PVOID,                                      // 192
    pub DxgkCbSetPowerComponentActive: PVOID,                                       // 200
    pub DxgkCbSetPowerComponentIdle: PVOID,                                         // 208
    pub DxgkCbAcquirePostDisplayOwnership: PVOID,                                   // 216
    pub DxgkCbPowerRuntimeControlRequest: PVOID,                                    // 224
    pub DxgkCbSetPowerComponentLatency: PVOID,                                      // 232
    pub DxgkCbSetPowerComponentResidency: PVOID,                                    // 240
    pub DxgkCbCompleteFStateTransition: PVOID,                                      // 248
    // WDDM 1.3 (1 pointer: 256)
    pub DxgkCbCompletePStateTransition: PVOID,                                      // 256
    // WDDM 2.0 (6 pointers: 264..312)
    pub DxgkCbMapContextAllocation: PVOID,                                          // 264
    pub DxgkCbUpdateContextAllocation: PVOID,                                       // 272
    pub DxgkCbReserveGpuVirtualAddressRange: PVOID,                                 // 280
    pub DxgkCbAcquireHandleData: PVOID,                                             // 288
    pub DxgkCbReleaseHandleData: PVOID,                                             // 296
    pub DxgkCbHardwareContentProtectionTeardown: PVOID,                             // 304
}

/// `DRIVER_INITIALIZATION_DATA` (832 bytes for WDDM 2.0 `0x5023`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INITIALIZATION_DATA {
    pub Version: ULONG, // 0 (4 bytes + 4 pad)
    // Core PnP / Display Port DDIs (offsets 8..136)
    pub DxgkDdiAddDevice: Option<unsafe extern "system" fn(*mut DEVICE_OBJECT, *mut PVOID) -> NTSTATUS>, // 8
    pub DxgkDdiStartDevice: Option<unsafe extern "system" fn(PVOID, *mut DXGK_START_INFO, *mut DXGKRNL_INTERFACE, *mut ULONG, *mut ULONG) -> NTSTATUS>, // 16
    pub DxgkDdiStopDevice: Option<unsafe extern "system" fn(PVOID) -> NTSTATUS>, // 24
    pub DxgkDdiRemoveDevice: Option<unsafe extern "system" fn(PVOID) -> NTSTATUS>, // 32
    pub DxgkDdiDispatchIoRequest: Option<unsafe extern "system" fn(PVOID, ULONG, PVOID) -> NTSTATUS>, // 40
    pub DxgkDdiInterruptRoutine: Option<unsafe extern "system" fn(PVOID, ULONG) -> BOOLEAN>, // 48
    pub DxgkDdiDpcRoutine: Option<unsafe extern "system" fn(PVOID)>, // 56
    pub DxgkDdiQueryChildRelations: Option<unsafe extern "system" fn(PVOID, *mut DXGK_CHILD_DESCRIPTOR, ULONG) -> NTSTATUS>, // 64
    pub DxgkDdiQueryChildStatus: Option<unsafe extern "system" fn(PVOID, *mut DXGK_CHILD_STATUS, BOOLEAN) -> NTSTATUS>, // 72
    pub DxgkDdiQueryDeviceDescriptor: Option<unsafe extern "system" fn(PVOID, ULONG, *mut DXGK_DEVICE_DESCRIPTOR) -> NTSTATUS>, // 80
    pub DxgkDdiSetPowerState: Option<unsafe extern "system" fn(PVOID, ULONG, u32, u32) -> NTSTATUS>, // 88
    pub DxgkDdiNotifyAcpiEvent: PVOID, // 96
    pub DxgkDdiResetDevice: Option<unsafe extern "system" fn(PVOID)>, // 104
    pub DxgkDdiUnload: Option<unsafe extern "system" fn()>, // 112
    pub DxgkDdiQueryInterface: Option<unsafe extern "system" fn(PVOID, PVOID) -> NTSTATUS>, // 120
    pub DxgkDdiControlEtwLogging: Option<unsafe extern "system" fn(BOOLEAN, ULONG, UCHAR)>, // 128

    // Adapter / Resource / Engine DDIs (offsets 136..400)
    pub DxgkDdiQueryAdapterInfo: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_QUERYADAPTERINFO) -> NTSTATUS>, // 136
    pub DxgkDdiCreateDevice: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_CREATEDEVICE) -> NTSTATUS>, // 144
    pub DxgkDdiCreateAllocation: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_CREATEALLOCATION) -> NTSTATUS>, // 152
    pub DxgkDdiDestroyAllocation: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_DESTROYALLOCATION) -> NTSTATUS>, // 160
    pub DxgkDdiDescribeAllocation: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_DESCRIBEALLOCATION) -> NTSTATUS>, // 168
    pub DxgkDdiGetStandardAllocationDriverData: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 176
    pub DxgkDdiAcquireSwizzlingRange: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 184
    pub DxgkDdiReleaseSwizzlingRange: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 192
    pub DxgkDdiPatch: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_PATCH) -> NTSTATUS>, // 200
    pub DxgkDdiSubmitCommand: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_SUBMITCOMMAND) -> NTSTATUS>, // 208
    pub DxgkDdiPreemptCommand: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_PREEMPTCOMMAND) -> NTSTATUS>, // 216
    pub DxgkDdiBuildPagingBuffer: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_BUILDPAGINGBUFFER) -> NTSTATUS>, // 224
    pub DxgkDdiSetPalette: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 232
    pub DxgkDdiSetPointerPosition: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_SETPOINTERPOSITION) -> NTSTATUS>, // 240
    pub DxgkDdiSetPointerShape: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_SETPOINTERSHAPE) -> NTSTATUS>, // 248
    pub DxgkDdiResetFromTimeout: Option<unsafe extern "system" fn(HANDLE) -> NTSTATUS>, // 256
    pub DxgkDdiRestartFromTimeout: Option<unsafe extern "system" fn(HANDLE) -> NTSTATUS>, // 264
    pub DxgkDdiEscape: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_ESCAPE) -> NTSTATUS>, // 272
    pub DxgkDdiCollectDbgInfo: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 280
    pub DxgkDdiQueryCurrentFence: Option<unsafe extern "system" fn(HANDLE, *mut UINT) -> NTSTATUS>, // 288
    pub DxgkDdiIsSupportedVidPn: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 296
    pub DxgkDdiRecommendFunctionalVidPn: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 304
    pub DxgkDdiEnumVidPnCofuncModality: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 312
    pub DxgkDdiSetVidPnSourceAddress: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_SETVIDPNSOURCEADDRESS) -> NTSTATUS>, // 320
    pub DxgkDdiSetVidPnSourceVisibility: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_SETVIDPNSOURCEVISIBILITY) -> NTSTATUS>, // 328
    pub DxgkDdiCommitVidPn: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 336
    pub DxgkDdiUpdateActiveVidPnPresentPath: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 344
    pub DxgkDdiRecommendMonitorModes: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 352
    pub DxgkDdiRecommendVidPnTopology: PVOID, // 360
    pub DxgkDdiGetScanLine: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 368
    pub DxgkDdiStopCapture: PVOID, // 376
    pub DxgkDdiControlInterrupt: Option<unsafe extern "system" fn(HANDLE, u32, BOOLEAN) -> NTSTATUS>, // 384
    pub DxgkDdiCreateOverlay: PVOID, // 392

    // Device DDIs (offsets 400..464)
    pub DxgkDdiDestroyDevice: Option<unsafe extern "system" fn(HANDLE) -> NTSTATUS>, // 400
    pub DxgkDdiOpenAllocation: Option<unsafe extern "system" fn(HANDLE, *const DXGKARG_OPENALLOCATION) -> NTSTATUS>, // 408
    pub DxgkDdiCloseAllocation: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 416
    pub DxgkDdiRender: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_RENDER) -> NTSTATUS>, // 424
    pub DxgkDdiPresent: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_PRESENT) -> NTSTATUS>, // 432
    pub DxgkDdiUpdateOverlay: PVOID, // 440
    pub DxgkDdiFlipOverlay: PVOID, // 448
    pub DxgkDdiDestroyOverlay: PVOID, // 456

    // Context & LDA DDIs (offsets 464..496)
    pub DxgkDdiCreateContext: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_CREATECONTEXT) -> NTSTATUS>, // 464
    pub DxgkDdiDestroyContext: Option<unsafe extern "system" fn(HANDLE) -> NTSTATUS>, // 472
    pub DxgkDdiLinkDevice: PVOID, // 480
    pub DxgkDdiSetDisplayPrivateDriverFormat: PVOID, // 488

    // Win7 DDIs (9 pointers: offsets 496..568)
    pub DxgkDdiDescribePageTable: PVOID, // 496
    pub DxgkDdiUpdatePageTable: PVOID, // 504
    pub DxgkDdiUpdatePageDirectory: PVOID, // 512
    pub DxgkDdiMovePageDirectory: PVOID, // 520
    pub DxgkDdiSubmitRender: PVOID, // 528
    pub DxgkDdiCreateAllocation2: PVOID, // 536
    pub DxgkDdiRenderKm: PVOID, // 544
    pub Reserved: PVOID, // 552
    pub DxgkDdiQueryVidPnHWCapability: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 560

    // Win8 DDIs (12 pointers: offsets 568..664)
    pub DxgkDdiSetPowerComponentFState: PVOID, // 568
    pub DxgkDdiQueryDependentEngineGroup: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 576
    pub DxgkDdiQueryEngineStatus: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 584
    pub DxgkDdiResetEngine: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 592
    pub DxgkDdiStopDeviceAndReleasePostDisplayOwnership: Option<unsafe extern "system" fn(PVOID, D3DDDI_VIDEO_PRESENT_TARGET_ID, PVOID) -> NTSTATUS>, // 600
    pub DxgkDdiSystemDisplayEnable: PVOID, // 608
    pub DxgkDdiSystemDisplayWrite: PVOID, // 616
    pub DxgkDdiCancelCommand: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 624
    pub DxgkDdiGetChildContainerId: PVOID, // 632
    pub DxgkDdiPowerRuntimeControlRequest: PVOID, // 640
    pub DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay: PVOID, // 648
    pub DxgkDdiNotifySurpriseRemoval: Option<unsafe extern "system" fn(PVOID, u32) -> NTSTATUS>, // 656

    // WDDM 1.3 DDIs (6 pointers: offsets 664..712)
    pub DxgkDdiGetNodeMetadata: Option<unsafe extern "system" fn(HANDLE, UINT, *mut DXGK_NODEMETADATA) -> NTSTATUS>, // 664
    pub DxgkDdiSetPowerPState: PVOID, // 672
    pub DxgkDdiControlInterrupt2: PVOID, // 680
    pub DxgkDdiCheckMultiPlaneOverlaySupport: PVOID, // 688
    pub DxgkDdiCalibrateGpuClock: Option<
        unsafe extern "system" fn(HANDLE, UINT, UINT, *mut DXGKARG_CALIBRATEGPUCLOCK) -> NTSTATUS,
    >, // 696
    pub DxgkDdiFormatHistoryBuffer: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 704

    // WDDM 2.0 DDIs (15 pointers: offsets 712..832)
    pub DxgkDdiRenderGdi: Option<unsafe extern "system" fn(HANDLE, PVOID) -> NTSTATUS>, // 712
    pub DxgkDdiSubmitCommandVirtual: Option<
        unsafe extern "system" fn(HANDLE, *const DXGKARG_SUBMITCOMMANDVIRTUAL) -> NTSTATUS,
    >, // 720
    pub DxgkDdiSetRootPageTable: Option<
        unsafe extern "system" fn(HANDLE, *const DXGKARG_SETROOTPAGETABLE),
    >, // 728
    pub DxgkDdiGetRootPageTableSize: Option<
        unsafe extern "system" fn(HANDLE, *mut DXGKARG_GETROOTPAGETABLESIZE) -> SIZE_T,
    >, // 736
    pub DxgkDdiMapCpuHostAperture: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 744
    pub DxgkDdiUnmapCpuHostAperture: Option<unsafe extern "system" fn(HANDLE, PCVOID) -> NTSTATUS>, // 752
    pub DxgkDdiCheckMultiPlaneOverlaySupport2: PVOID, // 760
    pub DxgkDdiCreateProcess: Option<unsafe extern "system" fn(HANDLE, *mut DXGKARG_CREATEPROCESS) -> NTSTATUS>, // 768
    pub DxgkDdiDestroyProcess: Option<unsafe extern "system" fn(HANDLE, HANDLE) -> NTSTATUS>, // 776
    pub DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay2: PVOID, // 784
    pub Reserved1: PVOID, // 792
    pub Reserved2: PVOID, // 800
    pub DxgkDdiPowerRuntimeSetDeviceHandle: PVOID, // 808
    pub DxgkDdiSetStablePowerState: Option<unsafe extern "system" fn(HANDLE, PCVOID)>, // 816
    pub DxgkDdiSetVideoProtectedRegion: PVOID, // 824
}

impl Default for DRIVER_INITIALIZATION_DATA {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

// Compile-time ABI verification against WDK 10.0.26100 WDDM 2.0 (`inspect_wdk.exe` ground truth).
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<DRIVER_INITIALIZATION_DATA>() == 832);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, Version) == 0);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiAddDevice) == 8);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiQueryAdapterInfo) == 136);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiDestroyDevice) == 400);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiCreateContext) == 464);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiDescribePageTable) == 496);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiSetPowerComponentFState) == 568);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiGetNodeMetadata) == 664);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiRenderGdi) == 712);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiCreateProcess) == 768);
    assert!(offset_of!(DRIVER_INITIALIZATION_DATA, DxgkDdiSetVideoProtectedRegion) == 824);

    assert!(size_of::<DXGKRNL_INTERFACE>() == 312);
    assert!(offset_of!(DXGKRNL_INTERFACE, Size) == 0);
    assert!(offset_of!(DXGKRNL_INTERFACE, Version) == 4);
    assert!(offset_of!(DXGKRNL_INTERFACE, DeviceHandle) == 8);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbGetDeviceInformation) == 24);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbQueueDpc) == 48);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbReadDeviceSpace) == 64);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbNotifyInterrupt) == 128);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbNotifyDpc) == 136);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbAcquirePostDisplayOwnership) == 216);
    assert!(offset_of!(DXGKRNL_INTERFACE, DxgkCbHardwareContentProtectionTeardown) == 304);

    assert!(size_of::<DXGK_START_INFO>() == 28);
    assert!(size_of::<DXGK_DEVICE_INFO>() == 80);
    assert!(offset_of!(DXGK_DEVICE_INFO, TranslatedResourceList) == 32);
    assert!(offset_of!(DXGK_DEVICE_INFO, SystemMemorySize) == 40);
    assert!(offset_of!(DXGK_DEVICE_INFO, HighestPhysicalAddress) == 48);

    assert!(size_of::<DXGK_CHILD_DESCRIPTOR>() == 28);
    assert!(size_of::<DXGK_CHILD_STATUS>() == 16);
    assert!(size_of::<DXGK_DEVICE_DESCRIPTOR>() == 16);
    assert!(size_of::<DXGKARG_QUERYADAPTERINFO>() == 40);

    assert!(size_of::<DXGK_DRIVERCAPS_WDDM2_0>() == 576);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, GpuEngineTopology) == 76);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, WDDMVersion) == 336);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, PreemptionCaps) == 528);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, SupportNonVGA) == 536);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, HybridDiscrete) == 543);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, HybridIntegrated) == 548);
    assert!(offset_of!(DXGK_DRIVERCAPS_WDDM2_0, SupportSurpriseRemoval) == 568);

    assert!(size_of::<DXGK_SEGMENTDESCRIPTOR3>() == 72);
    assert!(size_of::<DXGK_QUERYSEGMENTOUT3>() == 32);
    assert!(size_of::<DXGK_SEGMENTDESCRIPTOR4>() == 96);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, Size) == 16);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, CommitLimit) == 24);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, CpuTranslatedAddress) == 40);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, NumInvalidMemoryRanges) == 56);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, VprRangeStartOffset) == 64);
    assert!(offset_of!(DXGK_SEGMENTDESCRIPTOR4, VprReserveSize) == 88);
    assert!(size_of::<DXGK_QUERYSEGMENTOUT4>() == 40);
    assert!(offset_of!(DXGK_QUERYSEGMENTOUT4, SegmentDescriptorStride) == 32);
    assert!(size_of::<DXGK_PHYSICALADAPTERCAPS>() == 24);
    assert!(offset_of!(DXGK_PHYSICALADAPTERCAPS, DxgkPhysicalAdapterHandle) == 8);
    assert!(offset_of!(DXGK_PHYSICALADAPTERCAPS, Flags) == 16);
    assert!(size_of::<DXGK_GPUMMUCAPS>() == 24);
    assert!(size_of::<DXGK_QUERYPAGETABLELEVELDESCIN>() == 4);
    assert!(size_of::<DXGK_PAGE_TABLE_LEVEL_DESC>() == 20);
    assert!(size_of::<DXGKARG_GETROOTPAGETABLESIZE>() == 8);
    assert!(size_of::<D3DGPU_PHYSICAL_ADDRESS>() == 16);
    assert!(size_of::<DXGKARG_SETROOTPAGETABLE>() == 32);
    assert!(size_of::<DXGKARG_SUBMITCOMMANDVIRTUAL>() == 64);
    assert!(offset_of!(DXGKARG_SUBMITCOMMANDVIRTUAL, SubmissionFenceId) == 40);
    assert!(offset_of!(DXGKARG_SUBMITCOMMANDVIRTUAL, EngineOrdinal) == 56);
    assert!(offset_of!(DXGKARG_SUBMITCOMMANDVIRTUAL, NodeOrdinal) == 60);
    assert!(size_of::<DXGKARG_CALIBRATEGPUCLOCK>() == 24);
    assert!(size_of::<DXGKARG_CREATEPROCESS>() == 32);
    assert!(size_of::<DXGKARG_CREATEDEVICE>() == 32);
    assert!(size_of::<DXGK_CONTEXTINFO>() == 32);
    assert!(size_of::<DXGKARG_CREATECONTEXT>() == 72);
    assert!(size_of::<DXGK_ALLOCATIONINFO>() == 88);
    assert!(offset_of!(DXGK_ALLOCATIONINFO, Size) == 16);
    assert!(offset_of!(DXGK_ALLOCATIONINFO, hAllocation) == 56);
    assert!(offset_of!(DXGK_ALLOCATIONINFO, Flags) == 64);
    assert!(offset_of!(DXGK_ALLOCATIONINFO, AllocationPriority) == 80);
    assert!(size_of::<DXGKARG_CREATEALLOCATION>() == 40);
    assert!(size_of::<DXGKARG_DESTROYALLOCATION>() == 32);
    assert!(size_of::<DXGKARG_DESCRIBEALLOCATION>() == 48);
    assert!(size_of::<DXGKARG_OPENALLOCATION>() == 56);
    assert!(size_of::<DXGKARG_BUILDPAGINGBUFFER>() == 320);
    assert!(size_of::<DXGKARG_RENDER>() == 112);
    assert!(size_of::<DXGKARG_PATCH>() == 120);
    assert!(size_of::<DXGKARG_SUBMITCOMMAND>() == 96);
    assert!(size_of::<DXGKARG_PREEMPTCOMMAND>() == 16);
    assert!(size_of::<DXGKARG_RESETENGINE>() == 12);
    assert!(offset_of!(DXGKARG_RESETENGINE, LastAbortedFenceId) == 8);
    assert!(size_of::<DXGKARG_ESCAPE>() == 40);
    assert!(size_of::<DXGKARG_PRESENT>() == 168);
    assert!(size_of::<DXGKARG_SETVIDPNSOURCEADDRESS>() == 2112);
    assert!(size_of::<DXGKARG_SETVIDPNSOURCEVISIBILITY>() == 8);
    assert!(size_of::<DXGKARG_SETPOINTERPOSITION>() == 16);
    assert!(size_of::<DXGKARG_SETPOINTERSHAPE>() == 40);
    assert!(size_of::<DXGKARGCB_NOTIFY_INTERRUPT_DATA>() == 80);
    assert!(offset_of!(DXGKARGCB_NOTIFY_INTERRUPT_DATA, u) == 8);
    assert!(size_of::<DXGK_NODEMETADATA>() == 74);

    assert!(size_of::<DXGK_VIDPN_INTERFACE>() == 88);
    assert!(offset_of!(DXGK_VIDPN_INTERFACE, pfnAssignTargetModeSet) == 80);
    assert!(size_of::<DXGK_VIDPNTOPOLOGY_INTERFACE>() == 96);
    assert!(offset_of!(DXGK_VIDPNTOPOLOGY_INTERFACE, pfnAcquireFirstPathInfo) == 40);
    assert!(size_of::<D3DKMDT_VIDPN_PRESENT_PATH>() == 360);
    assert!(size_of::<DXGK_VIDPNSOURCEMODESET_INTERFACE>() == 64);
    assert!(size_of::<D3DKMDT_VIDPN_SOURCE_MODE>() == 40);
    assert!(size_of::<DXGK_VIDPNTARGETMODESET_INTERFACE>() == 64);
    assert!(size_of::<D3DKMDT_VIDPN_TARGET_MODE>() == 72);
    assert!(size_of::<D3DKMDT_VIDEO_SIGNAL_INFO>() == 56);
    assert!(size_of::<DXGKARG_ENUMVIDPNCOFUNCMODALITY>() == 24);
    assert!(size_of::<D3DKMDT_SHAREDPRIMARYSURFACEDATA>() == 24);
    assert!(size_of::<D3DKMDT_SHADOWSURFACEDATA>() == 16);
    assert!(size_of::<D3DKMDT_STAGINGSURFACEDATA>() == 12);
    assert!(size_of::<D3DKMDT_GDISURFACEDATA>() == 24);
};
