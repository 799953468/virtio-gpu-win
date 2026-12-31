//! Core Windows NT Kernel types, status codes, PnP resource descriptors, and kernel API imports.

use core::ffi::c_void;

pub type NTSTATUS = i32;
pub type HRESULT = i32;
pub type BOOLEAN = u8;
pub type BOOL = i32;
pub type UCHAR = u8;
pub type USHORT = u16;
pub type UINT16 = u16;
pub type ULONG = u32;
pub type UINT = u32;
pub type DWORD = u32;
pub type LONG = i32;
pub type LONGLONG = i64;
pub type ULONGLONG = u64;
pub type UINT64 = u64;
pub type SIZE_T = usize;
pub type WCHAR = u16;
pub type HANDLE = *mut c_void;
pub type PVOID = *mut c_void;
pub type PCVOID = *const c_void;
pub type KIRQL = u8;
pub type KSPIN_LOCK = usize;
pub type PHYSICAL_ADDRESS = i64;
pub type LARGE_INTEGER = i64;
pub type D3DGPU_VIRTUAL_ADDRESS = u64;
pub type D3DDDI_VIDEO_PRESENT_SOURCE_ID = u32;
pub type D3DDDI_VIDEO_PRESENT_TARGET_ID = u32;

// Common NTSTATUS codes
pub const STATUS_SUCCESS: NTSTATUS = 0x0000_0000;
pub const STATUS_PENDING: NTSTATUS = 0x0000_0103;
pub const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
pub const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
pub const STATUS_NO_SUCH_DEVICE: NTSTATUS = 0xC000_000Eu32 as i32;
pub const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017u32 as i32;
pub const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;
pub const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as i32;
pub const STATUS_DEVICE_REMOVED: NTSTATUS = 0xC000_02B6u32 as i32;
pub const STATUS_GRAPHICS_NO_VIDEO_MEMORY: NTSTATUS = 0xC01E_0100u32 as i32;
pub const STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER: NTSTATUS = 0xC01E_0000u32 as i32;
pub const STATUS_GRAPHICS_DATASET_IS_EMPTY: NTSTATUS = 0xC01E_034Bu32 as i32;

// Common HRESULT codes
pub const S_OK: HRESULT = 0;
pub const E_FAIL: HRESULT = 0x8000_4005u32 as i32;
pub const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
pub const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;
pub const E_NOTIMPL: HRESULT = 0x8000_4001u32 as i32;
pub const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
pub const DXGI_ERROR_UNSUPPORTED: HRESULT = 0x887A_0004u32 as i32;

// Pool allocation flags for `ExAllocatePool2` and `ExAllocatePoolWithTag`
pub const POOL_FLAG_NON_PAGED: u64 = 0x0000_0000_0000_0040;
/// `NonPagedPoolNx` (`512`) for `ExAllocatePoolWithTag` (supported on Windows 8 / 10 / 11 / Server 2012–2025).
pub const NON_PAGED_POOL_NX: u32 = 512;
pub const POOL_FLAG_PAGED: u64 = 0x0000_0000_0000_0100;

// `MmMapIoSpaceEx` page protection flags
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_NOCACHE: u32 = 0x200;
pub const PAGE_WRITECOMBINE: u32 = 0x400;

// PCI config space constant for `DxgkCbReadDeviceSpace`
pub const DXGK_WHICHSPACE_CONFIG: u32 = 0;

// PnP resource descriptor types (`CmResourceType*`)
pub const CM_RESOURCE_TYPE_PORT: u8 = 1;
pub const CM_RESOURCE_TYPE_INTERRUPT: u8 = 2;
pub const CM_RESOURCE_TYPE_MEMORY: u8 = 3;
pub const CM_RESOURCE_TYPE_MEMORY_LARGE: u8 = 7;

// `CM_PARTIAL_RESOURCE_DESCRIPTOR.Flags` for `CM_RESOURCE_TYPE_MEMORY_LARGE`
pub const CM_RESOURCE_MEMORY_LARGE_40: u16 = 0x0200;
pub const CM_RESOURCE_MEMORY_LARGE_48: u16 = 0x0400;
pub const CM_RESOURCE_MEMORY_LARGE_64: u16 = 0x0800;

// Memory caching type (`MEMORY_CACHING_TYPE`)
pub const MM_NON_CACHED: u32 = 0;
pub const MM_CACHED: u32 = 1;
pub const MM_WRITE_COMBINED: u32 = 2;

// `KPROCESSOR_MODE` values for `MmMapLockedPagesSpecifyCache`
pub const KERNEL_MODE: i8 = 0;
pub const USER_MODE: i8 = 1;

// `MM_PAGE_PRIORITY`
pub const NORMAL_PAGE_PRIORITY: u32 = 16;

// Registry constants for `RtlWriteRegistryValue` / `RtlQueryRegistryValues`
pub const RTL_REGISTRY_SERVICES: u32 = 1;
pub const REG_DWORD: u32 = 4;
pub const RTL_QUERY_REGISTRY_DIRECT: u32 = 0x0000_0020;
pub const RTL_QUERY_REGISTRY_TYPECHECK: u32 = 0x0000_0100;
pub const RTL_QUERY_REGISTRY_TYPECHECK_SHIFT: u32 = 24;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RTL_QUERY_REGISTRY_TABLE {
    pub QueryRoutine: PVOID,
    pub Flags: u32,
    pub Name: *mut u16,
    pub EntryContext: PVOID,
    pub DefaultType: u32,
    pub DefaultData: PVOID,
    pub DefaultLength: u32,
}

impl Default for RTL_QUERY_REGISTRY_TABLE {
    fn default() -> Self {
        Self {
            QueryRoutine: core::ptr::null_mut(),
            Flags: 0,
            Name: core::ptr::null_mut(),
            EntryContext: core::ptr::null_mut(),
            DefaultType: 0,
            DefaultData: core::ptr::null_mut(),
            DefaultLength: 0,
        }
    }
}

// DbgPrintEx component/level constants
pub const DPFLTR_IHVVIDEO_ID: u32 = 77;
pub const DPFLTR_ERROR_LEVEL: u32 = 0;
pub const DPFLTR_WARNING_LEVEL: u32 = 1;
pub const DPFLTR_TRACE_LEVEL: u32 = 2;
pub const DPFLTR_INFO_LEVEL: u32 = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GUID {
    pub Data1: u32,
    pub Data2: u16,
    pub Data3: u16,
    pub Data4: [u8; 8],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LUID {
    pub LowPart: u32,
    pub HighPart: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UNICODE_STRING {
    pub Length: u16,
    pub MaximumLength: u16,
    pub Buffer: *mut u16,
}

impl Default for UNICODE_STRING {
    fn default() -> Self {
        Self {
            Length: 0,
            MaximumLength: 0,
            Buffer: core::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

/// Opaque kernel `DRIVER_OBJECT`.
#[repr(C)]
pub struct DRIVER_OBJECT {
    _opaque: [u8; 0],
}

/// Opaque kernel `DEVICE_OBJECT`.
#[repr(C)]
pub struct DEVICE_OBJECT {
    _opaque: [u8; 0],
}

/// Opaque kernel `MDL` (Memory Descriptor List).
#[repr(C)]
pub struct MDL {
    pub Next: *mut MDL,
    pub Size: i16,
    pub MdlFlags: i16,
    pub AllocationProcessorNumber: u16,
    pub Reserved: u16,
    pub Process: PVOID,
    pub MappedSystemVa: PVOID,
    pub StartVa: PVOID,
    pub ByteCount: u32,
    pub ByteOffset: u32,
}

/// Packed `CM_PARTIAL_RESOURCE_DESCRIPTOR` (20 bytes in WDK `wdm.h` under `pshpack4.h`).
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CM_PARTIAL_RESOURCE_DESCRIPTOR {
    pub Type: u8,
    pub ShareDisposition: u8,
    pub Flags: u16,
    pub u: CM_PARTIAL_RESOURCE_DESCRIPTOR_U,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub union CM_PARTIAL_RESOURCE_DESCRIPTOR_U {
    pub Memory: CM_MEMORY_RESOURCE,
    pub Generic: [u32; 4],
}

#[repr(C, packed(4))]
#[derive(Debug, Clone, Copy, Default)]
pub struct CM_MEMORY_RESOURCE {
    pub Start: PHYSICAL_ADDRESS,
    pub Length: u32,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CM_PARTIAL_RESOURCE_LIST {
    pub Version: u16,
    pub Revision: u16,
    pub Count: u32,
    pub PartialDescriptors: [CM_PARTIAL_RESOURCE_DESCRIPTOR; 1],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CM_FULL_RESOURCE_DESCRIPTOR {
    pub InterfaceType: u32,
    pub BusNumber: u32,
    pub PartialResourceList: CM_PARTIAL_RESOURCE_LIST,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CM_RESOURCE_LIST {
    pub Count: u32,
    pub List: [CM_FULL_RESOURCE_DESCRIPTOR; 1],
}

/// Opaque Windows kernel `KTIMER` (64 bytes, 8-byte aligned on x64 WDK 10.0.26100).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct KTIMER {
    pub raw: [u64; 8],
}

impl Default for KTIMER {
    fn default() -> Self {
        Self { raw: [0; 8] }
    }
}

/// Opaque Windows kernel `KDPC` (64 bytes, 8-byte aligned on x64 WDK 10.0.26100).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct KDPC {
    pub raw: [u64; 8],
}

impl Default for KDPC {
    fn default() -> Self {
        Self { raw: [0; 8] }
    }
}

/// Opaque Windows kernel `KEVENT` (24 bytes / `DISPATCHER_HEADER`, 8-byte aligned on x64 WDK 10.0.26100).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct KEVENT {
    pub raw: [u64; 3],
}

impl Default for KEVENT {
    fn default() -> Self {
        Self { raw: [0; 3] }
    }
}

pub type PKDEFERRED_ROUTINE = unsafe extern "system" fn(
    Dpc: *mut KDPC,
    DeferredContext: PVOID,
    SystemArgument1: PVOID,
    SystemArgument2: PVOID,
);

// Real Windows Kernel & Display Port imports linked only when `kernel-imports` feature is active.
#[cfg(feature = "kernel-imports")]
extern "system" {
    pub fn DxgkInitialize(
        DriverObject: *mut DRIVER_OBJECT,
        RegistryPath: *mut UNICODE_STRING,
        DriverInitializationData: *mut crate::kmd::DRIVER_INITIALIZATION_DATA,
    ) -> NTSTATUS;

    pub fn ExAllocatePool2(Flags: u64, NumberOfBytes: SIZE_T, Tag: u32) -> PVOID;
    pub fn ExAllocatePoolWithTag(PoolType: u32, NumberOfBytes: SIZE_T, Tag: u32) -> PVOID;
    pub fn ExFreePoolWithTag(P: PVOID, Tag: u32);

    pub fn KeInitializeSpinLock(SpinLock: *mut KSPIN_LOCK);
    pub fn KeAcquireSpinLockRaiseToDpc(SpinLock: *mut KSPIN_LOCK) -> KIRQL;
    pub fn KeReleaseSpinLock(SpinLock: *mut KSPIN_LOCK, NewIrql: KIRQL);
    pub fn KeStallExecutionProcessor(MicroSeconds: u32);
    pub fn KeDelayExecutionThread(
        WaitMode: i8,
        Alertable: BOOLEAN,
        Interval: *const LARGE_INTEGER,
    ) -> NTSTATUS;
    pub fn KeInitializeEvent(Event: *mut KEVENT, Type: u32, State: BOOLEAN);
    pub fn KeSetEvent(Event: *mut KEVENT, Increment: i32, Wait: BOOLEAN) -> LONG;
    pub fn KeResetEvent(Event: *mut KEVENT) -> LONG;
    pub fn KeWaitForSingleObject(
        Object: PVOID,
        WaitReason: u32,
        WaitMode: i8,
        Alertable: BOOLEAN,
        Timeout: *const LARGE_INTEGER,
    ) -> NTSTATUS;
    pub fn KeQueryPerformanceCounter(PerformanceFrequency: *mut LARGE_INTEGER) -> LARGE_INTEGER;
    pub fn KeInitializeTimer(Timer: *mut KTIMER);
    pub fn KeInitializeDpc(
        Dpc: *mut KDPC,
        DeferredRoutine: PKDEFERRED_ROUTINE,
        DeferredContext: PVOID,
    );
    pub fn KeSetTimerEx(
        Timer: *mut KTIMER,
        DueTime: LARGE_INTEGER,
        Period: LONG,
        Dpc: *mut KDPC,
    ) -> BOOLEAN;
    pub fn KeCancelTimer(Timer: *mut KTIMER) -> BOOLEAN;
    pub fn KeFlushQueuedDpcs();

    pub fn MmMapIoSpaceEx(
        PhysicalAddress: PHYSICAL_ADDRESS,
        NumberOfBytes: SIZE_T,
        Protect: u32,
    ) -> PVOID;
    pub fn MmUnmapIoSpace(BaseAddress: PVOID, NumberOfBytes: SIZE_T);
    pub fn MmAllocateContiguousMemorySpecifyCache(
        NumberOfBytes: SIZE_T,
        LowestAcceptableAddress: PHYSICAL_ADDRESS,
        HighestAcceptableAddress: PHYSICAL_ADDRESS,
        BoundaryAddressMultiple: PHYSICAL_ADDRESS,
        CacheType: u32,
    ) -> PVOID;
    pub fn MmFreeContiguousMemory(BaseAddress: PVOID);
    pub fn MmGetPhysicalAddress(BaseAddress: PVOID) -> PHYSICAL_ADDRESS;
    pub fn IoAllocateMdl(
        VirtualAddress: PVOID,
        Length: ULONG,
        SecondaryBuffer: BOOLEAN,
        ChargeQuota: BOOLEAN,
        Irp: PVOID,
    ) -> *mut MDL;
    pub fn MmBuildMdlForNonPagedPool(MemoryDescriptorList: *mut MDL);
    pub fn MmMapLockedPagesSpecifyCache(
        MemoryDescriptorList: *mut MDL,
        AccessMode: i8,
        CacheType: u32,
        RequestedAddress: PVOID,
        BugCheckOnFailure: ULONG,
        Priority: u32,
    ) -> PVOID;
    pub fn MmUnmapLockedPages(BaseAddress: PVOID, MemoryDescriptorList: *mut MDL);
    pub fn IoFreeMdl(MemoryDescriptorList: *mut MDL);
    pub fn PsGetCurrentProcess() -> PVOID;
    pub fn RtlWriteRegistryValue(
        RelativeTo: u32,
        Path: *const u16,
        ValueName: *const u16,
        ValueType: u32,
        ValueData: PVOID,
        ValueLength: u32,
    ) -> NTSTATUS;
    pub fn RtlQueryRegistryValues(
        RelativeTo: u32,
        Path: *const u16,
        QueryTable: *mut RTL_QUERY_REGISTRY_TABLE,
        Context: PVOID,
        Environment: PVOID,
    ) -> NTSTATUS;
    pub fn DbgPrintEx(ComponentId: u32, Level: u32, Format: *const u8, ...) -> u32;
}

const _: () = {
    assert!(core::mem::size_of::<GUID>() == 16);
    assert!(core::mem::size_of::<LUID>() == 8);
    assert!(core::mem::size_of::<CM_PARTIAL_RESOURCE_DESCRIPTOR>() == 20);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<KTIMER>() == 64);
    assert!(core::mem::size_of::<KDPC>() == 64);
    assert!(core::mem::size_of::<RTL_QUERY_REGISTRY_TABLE>() == 56);
};
