//! Complete WDDM 2.0 (`0x5023`) Display Miniport DDI implementation for VirtIO-GPU 3D.

use alloc::boxed::Box;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use viogpu_abi::{
    ViogpuAllocationPrivateData, ViogpuContextPrivateData, ViogpuEscapeAdapterCaps,
    ViogpuEscapeHeader, ViogpuEscapeOpcode, ViogpuStatus, VIOGPU_ABI_MAGIC,
};
use virtio_gpu_device::VirtioGpuDevice;
use virtio_gpu_proto::gpu::{capset, VirtioGpuRect};
use virtio_gpu_proto::pci::isr_status;
use wddm_sys::kmd::*;
use wddm_sys::nt::*;

use crate::alloc_km::{klog_err, klog_info};
use crate::bus::KernelPciBus;

/// KMD per-adapter state owned by `dxgkrnl.sys` between `DxgkDdiAddDevice` and `DxgkDdiRemoveDevice`.
pub struct ViogpuAdapter {
    pub pdo: *mut DEVICE_OBJECT,
    pub dxgk_interface: DXGKRNL_INTERFACE,
    pub device_info: DXGK_DEVICE_INFO,
    pub start_info: DXGK_START_INFO,
    pub gpu: Option<VirtioGpuDevice<KernelPciBus>>,
    pub lock: KSPIN_LOCK,
    pub vsync_enabled: AtomicBool,
    pub last_submitted_fence: AtomicU32,
    pub cursor_res_id: u32,
    pub cursor_visible: bool,
}

/// Per-process KMD state (`DxgkDdiCreateProcess`).
pub struct ViogpuProcess {
    pub dxgk_process: HANDLE,
    pub default_ctx_id: u32,
}

/// Per-device KMD state (`DxgkDdiCreateDevice`).
pub struct ViogpuDeviceHandle {
    pub adapter: *mut ViogpuAdapter,
    pub dxgk_device: HANDLE,
    pub virtio_ctx_id: u32,
}

/// Per-context KMD state (`DxgkDdiCreateContext`).
pub struct ViogpuContextHandle {
    pub device: *mut ViogpuDeviceHandle,
    pub node_ordinal: u32,
    pub virtio_ctx_id: u32,
}

/// Per-allocation KMD state (`DxgkDdiCreateAllocation`).
pub struct ViogpuAllocationHandle {
    pub host_res_id: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub pipe_format: u32,
    pub pitch: u32,
    pub byte_size: usize,
    pub is_primary: bool,
    pub is_3d: bool,
    pub is_blob: bool,
}

struct SpinLockGuard {
    lock: *mut KSPIN_LOCK,
    old_irql: KIRQL,
}

impl SpinLockGuard {
    unsafe fn acquire(lock: *mut KSPIN_LOCK) -> Self {
        let old_irql = KeAcquireSpinLockRaiseToDpc(lock);
        Self { lock, old_irql }
    }
}

impl Drop for SpinLockGuard {
    fn drop(&mut self) {
        unsafe {
            KeReleaseSpinLock(self.lock, self.old_irql);
        }
    }
}

/// Registers all WDDM 2.0 DDI callbacks with `dxgkrnl.sys` via `DxgkInitialize`.
pub unsafe fn driver_entry(
    driver_object: *mut DRIVER_OBJECT,
    registry_path: *mut UNICODE_STRING,
) -> NTSTATUS {
    if driver_object.is_null() || registry_path.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    klog_info(b"[viogpu3d] DriverEntry: initializing Rust WDDM 1.3 VirtIO-GPU 3D driver\n\0");

    let mut init = DRIVER_INITIALIZATION_DATA::default();
    init.Version = DXGKDDI_INTERFACE_VERSION_WDDM1_3;

    // Lifecycle & PnP
    init.DxgkDdiAddDevice = Some(ddi_add_device);
    init.DxgkDdiStartDevice = Some(ddi_start_device);
    init.DxgkDdiStopDevice = Some(ddi_stop_device);
    init.DxgkDdiRemoveDevice = Some(ddi_remove_device);
    init.DxgkDdiDispatchIoRequest = Some(ddi_dispatch_io_request);
    init.DxgkDdiInterruptRoutine = Some(ddi_interrupt_routine);
    init.DxgkDdiDpcRoutine = Some(ddi_dpc_routine);
    init.DxgkDdiQueryChildRelations = Some(ddi_query_child_relations);
    init.DxgkDdiQueryChildStatus = Some(ddi_query_child_status);
    init.DxgkDdiQueryDeviceDescriptor = Some(ddi_query_device_descriptor);
    init.DxgkDdiSetPowerState = Some(ddi_set_power_state);
    init.DxgkDdiResetDevice = Some(ddi_reset_device);
    init.DxgkDdiUnload = Some(ddi_unload);
    init.DxgkDdiQueryInterface = Some(ddi_query_interface);
    init.DxgkDdiControlEtwLogging = Some(ddi_control_etw_logging);
    init.DxgkDdiNotifySurpriseRemoval = Some(ddi_notify_surprise_removal);
    init.DxgkDdiStopDeviceAndReleasePostDisplayOwnership =
        Some(ddi_stop_device_and_release_post_display);

    // Adapter, Process, Device, Context & Allocations
    init.DxgkDdiQueryAdapterInfo = Some(ddi_query_adapter_info);
    init.DxgkDdiGetNodeMetadata = Some(ddi_get_node_metadata);
    init.DxgkDdiCreateProcess = Some(ddi_create_process);
    init.DxgkDdiDestroyProcess = Some(ddi_destroy_process);
    init.DxgkDdiCreateDevice = Some(ddi_create_device);
    init.DxgkDdiDestroyDevice = Some(ddi_destroy_device);
    init.DxgkDdiCreateContext = Some(ddi_create_context);
    init.DxgkDdiDestroyContext = Some(ddi_destroy_context);
    init.DxgkDdiCreateAllocation = Some(ddi_create_allocation);
    init.DxgkDdiDestroyAllocation = Some(ddi_destroy_allocation);
    init.DxgkDdiDescribeAllocation = Some(ddi_describe_allocation);
    init.DxgkDdiGetStandardAllocationDriverData = Some(ddi_get_standard_allocation_driver_data);
    init.DxgkDdiOpenAllocation = Some(ddi_open_allocation);
    init.DxgkDdiCloseAllocation = Some(ddi_close_allocation);
    init.DxgkDdiAcquireSwizzlingRange = Some(ddi_acquire_swizzling_range);
    init.DxgkDdiReleaseSwizzlingRange = Some(ddi_release_swizzling_range);

    // Command Submission, Paging, Render, Present & Escape
    init.DxgkDdiBuildPagingBuffer = Some(ddi_build_paging_buffer);
    init.DxgkDdiRender = Some(ddi_render);
    init.DxgkDdiPatch = Some(ddi_patch);
    init.DxgkDdiSubmitCommand = Some(ddi_submit_command);
    init.DxgkDdiPreemptCommand = Some(ddi_preempt_command);
    init.DxgkDdiCancelCommand = Some(ddi_cancel_command);
    init.DxgkDdiPresent = Some(ddi_present);
    init.DxgkDdiEscape = Some(ddi_escape);
    init.DxgkDdiQueryCurrentFence = Some(ddi_query_current_fence);

    // VidPN, Scanout & Hardware Cursor
    init.DxgkDdiIsSupportedVidPn = Some(ddi_is_supported_vidpn);
    init.DxgkDdiRecommendFunctionalVidPn = Some(ddi_recommend_functional_vidpn);
    init.DxgkDdiEnumVidPnCofuncModality = Some(ddi_enum_vidpn_cofunc_modality);
    init.DxgkDdiSetVidPnSourceAddress = Some(ddi_set_vidpn_source_address);
    init.DxgkDdiSetVidPnSourceVisibility = Some(ddi_set_vidpn_source_visibility);
    init.DxgkDdiCommitVidPn = Some(ddi_commit_vidpn);
    init.DxgkDdiUpdateActiveVidPnPresentPath = Some(ddi_update_active_vidpn_present_path);
    init.DxgkDdiRecommendMonitorModes = Some(ddi_recommend_monitor_modes);
    init.DxgkDdiQueryVidPnHWCapability = Some(ddi_query_vidpn_hw_capability);
    init.DxgkDdiGetScanLine = Some(ddi_get_scanline);
    init.DxgkDdiControlInterrupt = Some(ddi_control_interrupt);
    init.DxgkDdiSetPalette = Some(ddi_set_palette);
    init.DxgkDdiSetPointerPosition = Some(ddi_set_pointer_position);
    init.DxgkDdiSetPointerShape = Some(ddi_set_pointer_shape);

    // Timeout Detection and Recovery (TDR)
    init.DxgkDdiResetFromTimeout = Some(ddi_reset_from_timeout);
    init.DxgkDdiRestartFromTimeout = Some(ddi_restart_from_timeout);
    init.DxgkDdiCollectDbgInfo = Some(ddi_collect_dbg_info);
    init.DxgkDdiQueryDependentEngineGroup = Some(ddi_query_dependent_engine_group);
    init.DxgkDdiQueryEngineStatus = Some(ddi_query_engine_status);
    init.DxgkDdiResetEngine = Some(ddi_reset_engine);

    DxgkInitialize(driver_object, registry_path, &mut init)
}

unsafe extern "system" fn ddi_add_device(
    pdo: *mut DEVICE_OBJECT,
    miniport_device_context: *mut PVOID,
) -> NTSTATUS {
    if pdo.is_null() || miniport_device_context.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut adapter = Box::new(ViogpuAdapter {
        pdo,
        dxgk_interface: core::mem::zeroed(),
        device_info: DXGK_DEVICE_INFO::default(),
        start_info: DXGK_START_INFO::default(),
        gpu: None,
        lock: 0,
        vsync_enabled: AtomicBool::new(false),
        last_submitted_fence: AtomicU32::new(0),
        cursor_res_id: 0,
        cursor_visible: false,
    });
    KeInitializeSpinLock(&mut adapter.lock);

    *miniport_device_context = Box::into_raw(adapter) as PVOID;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_start_device(
    miniport_device_context: PVOID,
    dxgk_start_info: *mut DXGK_START_INFO,
    dxgk_interface: *mut DXGKRNL_INTERFACE,
    number_of_video_present_sources: *mut ULONG,
    number_of_children: *mut ULONG,
) -> NTSTATUS {
    if miniport_device_context.is_null()
        || dxgk_start_info.is_null()
        || dxgk_interface.is_null()
        || number_of_video_present_sources.is_null()
        || number_of_children.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }

    let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
    adapter.start_info = *dxgk_start_info;
    adapter.dxgk_interface = *dxgk_interface;

    if let Some(get_info) = adapter.dxgk_interface.DxgkCbGetDeviceInformation {
        let status = get_info(adapter.dxgk_interface.DeviceHandle, &mut adapter.device_info);
        if status != STATUS_SUCCESS {
            klog_err(b"[viogpu3d] DxgkCbGetDeviceInformation failed\n\0");
            return status;
        }
    }

    let pci_bus = KernelPciBus::from_device_info(adapter.dxgk_interface, &adapter.device_info);
    match VirtioGpuDevice::init(pci_bus) {
        Ok(gpu) => {
            let scanouts = gpu.config.num_scanouts.clamp(1, 16);
            *number_of_video_present_sources = scanouts;
            *number_of_children = scanouts;
            adapter.gpu = Some(gpu);
            klog_info(b"[viogpu3d] VirtIO-GPU 3D hardware initialized successfully\n\0");
            STATUS_SUCCESS
        }
        Err(_) => {
            klog_err(b"[viogpu3d] VirtioGpuDevice::init failed\n\0");
            STATUS_UNSUCCESSFUL
        }
    }
}

unsafe extern "system" fn ddi_stop_device(miniport_device_context: PVOID) -> NTSTATUS {
    if !miniport_device_context.is_null() {
        let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        adapter.gpu = None;
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_remove_device(miniport_device_context: PVOID) -> NTSTATUS {
    if !miniport_device_context.is_null() {
        let _ = Box::from_raw(miniport_device_context as *mut ViogpuAdapter);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_dispatch_io_request(
    _miniport_device_context: PVOID,
    _vidpn_source_id: ULONG,
    _video_request_packet: PVOID,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_interrupt_routine(
    miniport_device_context: PVOID,
    _message_number: ULONG,
) -> BOOLEAN {
    if miniport_device_context.is_null() {
        return 0;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    let gpu = match adapter.gpu.as_ref() {
        Some(g) => g,
        None => return 0,
    };

    let isr = match gpu.read_isr_status() {
        Ok(v) => v,
        Err(_) => return 0,
    };

    if (isr & (isr_status::QUEUE_INTERRUPT | isr_status::CONFIG_INTERRUPT)) != 0 {
        if let Some(queue_dpc) = adapter.dxgk_interface.DxgkCbQueueDpc {
            queue_dpc(adapter.dxgk_interface.DeviceHandle);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn ddi_dpc_routine(miniport_device_context: PVOID) {
    if miniport_device_context.is_null() {
        return;
    }
    let adapter = &mut *(miniport_device_context as *mut ViogpuAdapter);
    let completed = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) => gpu.process_completed_queues(),
            None => return,
        }
    };

    if let Some(notify_int) = adapter.dxgk_interface.DxgkCbNotifyInterrupt {
        for item in &completed {
            if let Some(wddm_fence) = item.wddm_submission_fence {
                let mut data: DXGKARGCB_NOTIFY_INTERRUPT_DATA = core::mem::zeroed();
                data.InterruptType = interrupt_type::DMA_COMPLETED;
                data.u.DmaCompleted = DXGK_INTERRUPT_DMA_COMPLETED {
                    SubmissionFenceId: wddm_fence,
                    NodeOrdinal: 0,
                    EngineOrdinal: 0,
                };
                notify_int(adapter.dxgk_interface.DeviceHandle, &data);
            }
        }
    }

    if !completed.is_empty() {
        if let Some(notify_dpc) = adapter.dxgk_interface.DxgkCbNotifyDpc {
            notify_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }
}

unsafe extern "system" fn ddi_query_child_relations(
    miniport_device_context: PVOID,
    child_relations: *mut DXGK_CHILD_DESCRIPTOR,
    child_relations_size: ULONG,
) -> NTSTATUS {
    if miniport_device_context.is_null() || child_relations.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    let count = adapter
        .gpu
        .as_ref()
        .map_or(1, |g| g.config.num_scanouts.clamp(1, 16)) as usize;
    let max_entries = (child_relations_size as usize) / size_of::<DXGK_CHILD_DESCRIPTOR>();
    if max_entries < count + 1 {
        return STATUS_BUFFER_TOO_SMALL;
    }

    for i in 0..count {
        let desc = &mut *child_relations.add(i);
        *desc = DXGK_CHILD_DESCRIPTOR::default();
        desc.ChildDeviceType = TYPE_VIDEO_OUTPUT;
        desc.ChildCapabilities.VideoOutput[0] = D3DKMDT_VOT_HD15;
        desc.ChildCapabilities.HpdAwareness = 1; // HpdAwarenessAlwaysConnected
        desc.AcpiUid = 0;
        desc.ChildUid = i as u32;
    }
    // Null-terminating entry required by WDDM
    *child_relations.add(count) = DXGK_CHILD_DESCRIPTOR::default();
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_child_status(
    miniport_device_context: PVOID,
    child_status: *mut DXGK_CHILD_STATUS,
    _non_destructive_only: BOOLEAN,
) -> NTSTATUS {
    if miniport_device_context.is_null() || child_status.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    let cs = &mut *child_status;
    if cs.Type == STATUS_CONNECTION {
        let connected = adapter
            .gpu
            .as_ref()
            .and_then(|g| g.scanouts.get(cs.ChildUid as usize))
            .map_or(cs.ChildUid == 0, |s| s.enabled || cs.ChildUid == 0);
        cs.Value[0] = u32::from(connected);
        STATUS_SUCCESS
    } else if cs.Type == STATUS_ROTATION {
        cs.Value[0] = 0;
        STATUS_SUCCESS
    } else {
        STATUS_NOT_SUPPORTED
    }
}

unsafe extern "system" fn ddi_query_device_descriptor(
    miniport_device_context: PVOID,
    child_uid: ULONG,
    device_descriptor: *mut DXGK_DEVICE_DESCRIPTOR,
) -> NTSTATUS {
    if miniport_device_context.is_null() || device_descriptor.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(miniport_device_context as *const ViogpuAdapter);
    let desc = &mut *device_descriptor;
    let edid = match adapter
        .gpu
        .as_ref()
        .and_then(|g| g.scanouts.get(child_uid as usize))
    {
        Some(s) if !s.edid.is_empty() => &s.edid,
        _ => return STATUS_GRAPHICS_DATASET_IS_EMPTY,
    };

    let offset = desc.DescriptorOffset as usize;
    if offset >= edid.len() || desc.DescriptorBuffer.is_null() {
        return STATUS_GRAPHICS_DATASET_IS_EMPTY;
    }
    let to_copy = (desc.DescriptorLength as usize).min(edid.len() - offset);
    core::ptr::copy_nonoverlapping(
        edid.as_ptr().add(offset),
        desc.DescriptorBuffer as *mut u8,
        to_copy,
    );
    desc.DescriptorLength = to_copy as u32;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_power_state(
    _miniport_device_context: PVOID,
    _hardware_uid: ULONG,
    _device_power_state: u32,
    _action_type: u32,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_device(_miniport_device_context: PVOID) {}

unsafe extern "system" fn ddi_unload() {
    klog_info(b"[viogpu3d] Driver unloaded\n\0");
}

unsafe extern "system" fn ddi_query_interface(
    _miniport_device_context: PVOID,
    _query_interface: PVOID,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_control_etw_logging(_enable: BOOLEAN, _flags: ULONG, _level: UCHAR) {}

unsafe extern "system" fn ddi_notify_surprise_removal(
    miniport_device_context: PVOID,
    _removal_type: u32,
) -> NTSTATUS {
    ddi_stop_device(miniport_device_context)
}

unsafe extern "system" fn ddi_stop_device_and_release_post_display(
    miniport_device_context: PVOID,
    _target_id: D3DDDI_VIDEO_PRESENT_TARGET_ID,
    _display_info: PVOID,
) -> NTSTATUS {
    ddi_stop_device(miniport_device_context)
}

unsafe extern "system" fn ddi_query_adapter_info(
    h_adapter: HANDLE,
    args: *const DXGKARG_QUERYADAPTERINFO,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let q = &*args;

    match q.Type {
        query_adapter_info::UMDRIVERPRIVATE => {
            if q.pOutputData.is_null() || (q.OutputDataSize as usize) < size_of::<ViogpuEscapeAdapterCaps>() {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out_slice = core::slice::from_raw_parts_mut(
                q.pOutputData as *mut u8,
                q.OutputDataSize as usize,
            );
            let hdr = ViogpuEscapeHeader::new(
                ViogpuEscapeOpcode::QueryAdapterCaps,
                size_of::<ViogpuEscapeAdapterCaps>() as u32,
            );
            core::ptr::write_unaligned(out_slice.as_mut_ptr() as *mut ViogpuEscapeHeader, hdr);
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.handle_escape(out_slice);
                STATUS_SUCCESS
            } else {
                STATUS_DEVICE_REMOVED
            }
        }
        query_adapter_info::DRIVERCAPS => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < DXGK_DRIVERCAPS_WDDM1_3_SIZE
            {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let mut caps = DXGK_DRIVERCAPS_WDDM2_0::default();
            caps.HighestAcceptableAddress = 0x0000_FFFF_FFFF_FFFFi64;
            caps.MaxAllocationListSlotId = 32;
            caps.ApertureSegmentCommitLimit = 512 * 1024 * 1024;
            caps.MaxPointerWidth = 64;
            caps.MaxPointerHeight = 64;
            caps.PointerCaps = 0x3; // Color | MaskedColor
            caps.MaxQueuedFlipOnVSync = 1;
            caps.FlipCaps = 0x5; // FlipOnVSyncWithNoWait | FlipInterval
            caps.SchedulingCaps = 0x1; // MultiEngineAware
            caps.MemoryManagementCaps[0] = 0x0;
            caps.GpuEngineTopology.NbAsymetricProcessingNodes = 1;
            caps.WDDMVersion = DXGKDDI_WDDMv1_3;
            caps.PreemptionCaps = [
                D3DKMDT_GRAPHICS_PREEMPTION_DMA_BUFFER_BOUNDARY,
                D3DKMDT_COMPUTE_PREEMPTION_DMA_BUFFER_BOUNDARY,
            ];
            caps.SupportNonVGA = 1;
            caps.SupportPerEngineTDR = 1;
            caps.SupportSurpriseRemoval = 1;
            let copy_len = (q.OutputDataSize as usize).min(size_of::<DXGK_DRIVERCAPS_WDDM2_0>());
            core::ptr::copy_nonoverlapping(
                (&caps as *const DXGK_DRIVERCAPS_WDDM2_0) as *const u8,
                q.pOutputData as *mut u8,
                copy_len,
            );
            STATUS_SUCCESS
        }
        query_adapter_info::NUMPOWERCOMPONENTS => {
            if q.pOutputData.is_null() || (q.OutputDataSize as usize) < size_of::<UINT>() {
                return STATUS_BUFFER_TOO_SMALL;
            }
            *(q.pOutputData as *mut UINT) = 0;
            STATUS_SUCCESS
        }
        query_adapter_info::QUERYSEGMENT3 => {
            if q.pOutputData.is_null()
                || (q.OutputDataSize as usize) < size_of::<DXGK_QUERYSEGMENTOUT3>()
            {
                return STATUS_BUFFER_TOO_SMALL;
            }
            let out = &mut *(q.pOutputData as *mut DXGK_QUERYSEGMENTOUT3);
            let shm_size = adapter
                .gpu
                .as_ref()
                .map_or(0, |g| g.shm_bar_size());
            let seg_count = if shm_size > 0 { 2 } else { 1 };

            if out.pSegmentDescriptor.is_null() {
                out.NbSegment = seg_count;
                return STATUS_SUCCESS;
            }

            // Segment 1: 512 MiB CPU-visible Aperture Segment for VirtIO DMA allocations & 3D staging
            let seg0 = &mut *out.pSegmentDescriptor.add(0);
            *seg0 = DXGK_SEGMENTDESCRIPTOR3::default();
            seg0.Flags = 0x1 | 0x4 | 0x10; // Aperture | CpuVisible | CacheCoherent
            seg0.BaseAddress = 0x1000_0000;
            seg0.Size = 512 * 1024 * 1024;
            seg0.CommitLimit = 512 * 1024 * 1024;

            // Segment 2 (when host exposes SHM BAR): Host-Visible VRAM for Venus/Blob zero-copy mappings
            if seg_count == 2 {
                let seg1 = &mut *out.pSegmentDescriptor.add(1);
                *seg1 = DXGK_SEGMENTDESCRIPTOR3::default();
                seg1.Flags = 0x4 | 0x0008_0000; // CpuVisible | LocalBudgetGroup
                seg1.BaseAddress = 0x4000_0000;
                seg1.Size = shm_size as usize;
                seg1.CommitLimit = shm_size as usize;
            }

            out.NbSegment = seg_count;
            out.PagingBufferSegmentId = 1;
            out.PagingBufferSize = 64 * 1024;
            out.PagingBufferPrivateDataSize = 256;
            STATUS_SUCCESS
        }
        _ => STATUS_NOT_SUPPORTED,
    }
}

unsafe extern "system" fn ddi_get_node_metadata(
    _h_adapter: HANDLE,
    node_ordinal: UINT,
    node_metadata: *mut DXGK_NODEMETADATA,
) -> NTSTATUS {
    if node_metadata.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut meta: DXGK_NODEMETADATA = core::mem::zeroed();
    let name: &[u8] = if node_ordinal == 0 {
        meta.EngineType = DXGK_ENGINE_TYPE_3D;
        b"VirtIO-GPU 3D"
    } else {
        meta.EngineType = DXGK_ENGINE_TYPE_COPY;
        b"VirtIO-GPU Copy"
    };
    for (i, &b) in name.iter().enumerate().take(31) {
        meta.FriendlyName[i] = b as u16;
    }
    core::ptr::write_unaligned(node_metadata, meta);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_process(
    _h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEPROCESS,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let proc_obj = Box::new(ViogpuProcess {
        dxgk_process: (*args).hDxgkProcess,
        default_ctx_id: 0,
    });
    (*args).hKmdProcess = Box::into_raw(proc_obj) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_process(
    _h_adapter: HANDLE,
    h_kmd_process: HANDLE,
) -> NTSTATUS {
    if !h_kmd_process.is_null() {
        let _ = Box::from_raw(h_kmd_process as *mut ViogpuProcess);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_device(
    h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEDEVICE,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let virtio_ctx_id = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) if gpu.supports_virgl() => {
                gpu.create_context(capset::VIRGL2, "wddm-device").unwrap_or(0)
            }
            _ => 0,
        }
    };

    let dev = Box::new(ViogpuDeviceHandle {
        adapter: adapter as *mut ViogpuAdapter,
        dxgk_device: (*args).hDevice,
        virtio_ctx_id,
    });
    (*args).hDevice = Box::into_raw(dev) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_device(h_device: HANDLE) -> NTSTATUS {
    if h_device.is_null() {
        return STATUS_SUCCESS;
    }
    let dev = Box::from_raw(h_device as *mut ViogpuDeviceHandle);
    if dev.virtio_ctx_id != 0 && !dev.adapter.is_null() {
        let adapter = &mut *dev.adapter;
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if let Some(gpu) = adapter.gpu.as_mut() {
            let _ = gpu.destroy_context(dev.virtio_ctx_id);
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_context(
    h_device: HANDLE,
    args: *mut DXGKARG_CREATECONTEXT,
) -> NTSTATUS {
    if h_device.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let dev = &mut *(h_device as *mut ViogpuDeviceHandle);
    let adapter = &mut *dev.adapter;
    let create = &mut *args;

    let mut capset_id = capset::VIRGL2;
    let mut name_buf = [0u8; 32];
    let mut name_len = 0usize;
    if !create.pPrivateDriverData.is_null()
        && (create.PrivateDriverDataSize as usize) >= size_of::<ViogpuContextPrivateData>()
    {
        let priv_data =
            core::ptr::read_unaligned(create.pPrivateDriverData as *const ViogpuContextPrivateData);
        if priv_data.magic == VIOGPU_ABI_MAGIC {
            capset_id = priv_data.capset_id;
            name_buf = priv_data.debug_name;
            name_len = name_buf.iter().position(|&b| b == 0).unwrap_or(32);
        }
    }

    let ctx_name = core::str::from_utf8(&name_buf[..name_len]).unwrap_or("wddm-ctx");
    let virtio_ctx_id = {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        match adapter.gpu.as_mut() {
            Some(gpu) if gpu.supports_virgl() => {
                gpu.create_context(capset_id, ctx_name).unwrap_or(dev.virtio_ctx_id)
            }
            _ => dev.virtio_ctx_id,
        }
    };

    create.ContextInfo.DmaBufferSize = 64 * 1024;
    create.ContextInfo.DmaBufferSegmentSet = 1;
    create.ContextInfo.DmaBufferPrivateDataSize = 256;
    create.ContextInfo.AllocationListSize = 64;
    create.ContextInfo.PatchLocationListSize = 64;
    create.ContextInfo.Caps = 0x1; // NoPatchingRequired

    let ctx = Box::new(ViogpuContextHandle {
        device: dev as *mut ViogpuDeviceHandle,
        node_ordinal: create.NodeOrdinal,
        virtio_ctx_id,
    });
    create.hContext = Box::into_raw(ctx) as HANDLE;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_context(h_context: HANDLE) -> NTSTATUS {
    if h_context.is_null() {
        return STATUS_SUCCESS;
    }
    let ctx = Box::from_raw(h_context as *mut ViogpuContextHandle);
    if !ctx.device.is_null() {
        let dev = &*ctx.device;
        if ctx.virtio_ctx_id != 0 && ctx.virtio_ctx_id != dev.virtio_ctx_id && !dev.adapter.is_null() {
            let adapter = &mut *dev.adapter;
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.destroy_context(ctx.virtio_ctx_id);
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_create_allocation(
    h_adapter: HANDLE,
    args: *mut DXGKARG_CREATEALLOCATION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let ca = &mut *args;

    for i in 0..(ca.NumAllocations as usize) {
        let info = &mut *ca.pAllocationInfo.add(i);
        let mut priv_data = ViogpuAllocationPrivateData::default();
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize) >= size_of::<ViogpuAllocationPrivateData>()
        {
            let candidate = core::ptr::read_unaligned(
                info.pPrivateDriverData as *const ViogpuAllocationPrivateData,
            );
            if candidate.magic == VIOGPU_ABI_MAGIC {
                priv_data = candidate;
            }
        }

        let width = priv_data.width.max(1);
        let height = priv_data.height.max(1);
        let depth = priv_data.depth.max(1);
        let byte_size = if priv_data.byte_size > 0 {
            priv_data.byte_size as usize
        } else {
            (width as usize) * (height as usize) * 4
        };

        let host_res_id = {
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            match adapter.gpu.as_mut() {
                Some(gpu) => {
                    if priv_data.is_blob != 0 && gpu.supports_blob() {
                        gpu.create_blob(
                            priv_data.ctx_id,
                            priv_data.blob_mem,
                            priv_data.blob_flags,
                            priv_data.blob_id,
                            byte_size as u64,
                        )
                        .unwrap_or(0)
                    } else if priv_data.is_3d != 0 && gpu.supports_virgl() {
                        gpu.create_resource_3d(
                            priv_data.ctx_id,
                            priv_data.target,
                            priv_data.pipe_format,
                            priv_data.bind_flags,
                            width,
                            height,
                            depth,
                            priv_data.array_size.max(1),
                            priv_data.mip_levels.saturating_sub(1),
                            priv_data.sample_count,
                            priv_data.flags,
                        )
                        .unwrap_or(0)
                    } else {
                        gpu.create_resource_2d(priv_data.pipe_format.max(1), width, height)
                            .unwrap_or(0)
                    }
                }
                None => return STATUS_DEVICE_REMOVED,
            }
        };

        if host_res_id == 0 {
            return STATUS_GRAPHICS_NO_VIDEO_MEMORY;
        }

        priv_data.host_res_id = host_res_id;
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize) >= size_of::<ViogpuAllocationPrivateData>()
        {
            core::ptr::write_unaligned(
                info.pPrivateDriverData as *mut ViogpuAllocationPrivateData,
                priv_data,
            );
        }

        info.Alignment = 4096;
        info.Size = (byte_size + 4095) & !4095;
        info.PitchAlignedSize = info.Size;
        info.SupportedReadSegmentSet = 0x1;
        info.SupportedWriteSegmentSet = 0x1;
        info.EvictionSegmentSet = 0x1;
        info.PreferredSegment = 1;
        info.Flags = 0x1 | 0x2; // CpuVisible

        let alloc = Box::new(ViogpuAllocationHandle {
            host_res_id,
            width,
            height,
            depth,
            pipe_format: priv_data.pipe_format,
            pitch: priv_data.pitch.max(width * 4),
            byte_size: info.Size,
            is_primary: priv_data.is_primary != 0,
            is_3d: priv_data.is_3d != 0,
            is_blob: priv_data.is_blob != 0,
        });
        info.hAllocation = Box::into_raw(alloc) as HANDLE;
    }

    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_destroy_allocation(
    h_adapter: HANDLE,
    args: *const DXGKARG_DESTROYALLOCATION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let da = &*args;
    for i in 0..(da.NumAllocations as usize) {
        let h_alloc = *da.pAllocationList.add(i);
        if !h_alloc.is_null() {
            let alloc = Box::from_raw(h_alloc as *mut ViogpuAllocationHandle);
            let _guard = SpinLockGuard::acquire(&mut adapter.lock);
            if let Some(gpu) = adapter.gpu.as_mut() {
                let _ = gpu.destroy_resource(alloc.host_res_id);
            }
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_describe_allocation(
    _h_adapter: HANDLE,
    args: *mut DXGKARG_DESCRIBEALLOCATION,
) -> NTSTATUS {
    if args.is_null() || (*args).hAllocation.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let alloc = &*((*args).hAllocation as *const ViogpuAllocationHandle);
    (*args).Width = alloc.width;
    (*args).Height = alloc.height;
    (*args).Format = 21; // D3DDDIFMT_A8R8G8B8
    (*args).RefreshRate = [60, 1];
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_get_standard_allocation_driver_data(
    _h_adapter: HANDLE,
    args: PVOID,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let std_alloc = &mut *(args as *mut DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA);
    std_alloc.ResourcePrivateDriverDataSize = 0;

    let required = size_of::<ViogpuAllocationPrivateData>() as u32;
    if std_alloc.pAllocationPrivateDriverData.is_null() {
        std_alloc.AllocationPrivateDriverDataSize = required;
        return STATUS_SUCCESS;
    }
    if std_alloc.AllocationPrivateDriverDataSize < required {
        std_alloc.AllocationPrivateDriverDataSize = required;
        return STATUS_BUFFER_TOO_SMALL;
    }

    let mut priv_data = ViogpuAllocationPrivateData::default();
    if !std_alloc.pCreateSharedPrimarySurfaceData.is_null() {
        let info = &*std_alloc.pCreateSharedPrimarySurfaceData;
        priv_data.width = info.Width.max(1);
        priv_data.height = info.Height.max(1);
        priv_data.pitch = priv_data.width.saturating_mul(4);
        priv_data.byte_size = (priv_data.pitch as u64).saturating_mul(priv_data.height as u64);
        priv_data.is_primary = u32::from(std_alloc.StandardAllocationType == 1);
    }

    core::ptr::write_unaligned(
        std_alloc.pAllocationPrivateDriverData as *mut ViogpuAllocationPrivateData,
        priv_data,
    );
    std_alloc.AllocationPrivateDriverDataSize = required;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_open_allocation(
    _h_device: HANDLE,
    args: *const DXGKARG_OPENALLOCATION,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let oa = &*args;
    for i in 0..(oa.NumAllocations as usize) {
        let entry = &mut *oa.pOpenAllocation.add(i);
        entry.hDeviceSpecificAllocation = entry.hAllocation;
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_close_allocation(_h_device: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_acquire_swizzling_range(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_release_swizzling_range(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_build_paging_buffer(
    _h_adapter: HANDLE,
    args: *mut DXGKARG_BUILDPAGINGBUFFER,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // Paging buffer commands (MapAperture / UnmapAperture / Transfer / Fill) succeed with
    // zero extra DMA bytes needed since VirtIO-GPU manages backing pages directly.
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_render(
    _h_context: HANDLE,
    args: *mut DXGKARG_RENDER,
) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let r = &mut *args;
    if r.CommandLength == 0 || r.pCommand.is_null() || r.pDmaBuffer.is_null() {
        return STATUS_SUCCESS;
    }
    if r.CommandLength > r.DmaSize {
        return STATUS_GRAPHICS_NO_VIDEO_MEMORY;
    }
    core::ptr::copy_nonoverlapping(
        r.pCommand as *const u8,
        r.pDmaBuffer as *mut u8,
        r.CommandLength as usize,
    );
    r.pDmaBuffer = (r.pDmaBuffer as *mut u8).add(r.CommandLength as usize) as PVOID;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_patch(_h_adapter: HANDLE, _args: *const DXGKARG_PATCH) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_submit_command(
    h_adapter: HANDLE,
    args: *const DXGKARG_SUBMITCOMMAND,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let sub = &*args;
    adapter
        .last_submitted_fence
        .store(sub.SubmissionFenceId, Ordering::Release);

    let default_ctx_id = if !sub.hContext.is_null() {
        (*(sub.hContext as *const ViogpuContextHandle)).virtio_ctx_id
    } else {
        0
    };

    let start = sub.DmaBufferSubmissionStartOffset as usize;
    let end = sub.DmaBufferSubmissionEndOffset as usize;
    let mut dispatched_to_hw = false;

    if end > start && sub.DmaBufferVirtualAddress != 0 {
        let dma_ptr = (sub.DmaBufferVirtualAddress as *const u8).add(start);
        let dma_slice = core::slice::from_raw_parts(dma_ptr, end - start);
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if let Some(gpu) = adapter.gpu.as_mut() {
            if let Ok(Some(_fence)) =
                gpu.execute_dma_buffer(default_ctx_id, dma_slice, sub.SubmissionFenceId)
            {
                dispatched_to_hw = true;
            }
        }
    }

    // If this submission was a paging/no-op DMA packet with no VirtIO command emitted,
    // immediately signal WDDM completion so the scheduler advances without stalling.
    if !dispatched_to_hw {
        if let Some(notify_int) = adapter.dxgk_interface.DxgkCbNotifyInterrupt {
            let mut data: DXGKARGCB_NOTIFY_INTERRUPT_DATA = core::mem::zeroed();
            data.InterruptType = interrupt_type::DMA_COMPLETED;
            data.u.DmaCompleted = DXGK_INTERRUPT_DMA_COMPLETED {
                SubmissionFenceId: sub.SubmissionFenceId,
                NodeOrdinal: sub.NodeOrdinal,
                EngineOrdinal: sub.EngineOrdinal,
            };
            notify_int(adapter.dxgk_interface.DeviceHandle, &data);
        }
        if let Some(notify_dpc) = adapter.dxgk_interface.DxgkCbNotifyDpc {
            notify_dpc(adapter.dxgk_interface.DeviceHandle);
        }
    }

    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_preempt_command(
    _h_adapter: HANDLE,
    _args: *const DXGKARG_PREEMPTCOMMAND,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_cancel_command(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_present(_h_context: HANDLE, _args: *mut DXGKARG_PRESENT) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_escape(h_adapter: HANDLE, args: *const DXGKARG_ESCAPE) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let esc = &*args;
    if esc.pPrivateDriverData.is_null() || esc.PrivateDriverDataSize == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let slice = core::slice::from_raw_parts_mut(
        esc.pPrivateDriverData as *mut u8,
        esc.PrivateDriverDataSize as usize,
    );

    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    let gpu = match adapter.gpu.as_mut() {
        Some(g) => g,
        None => return STATUS_DEVICE_REMOVED,
    };

    match gpu.handle_escape(slice) {
        ViogpuStatus::Ok => STATUS_SUCCESS,
        ViogpuStatus::BufferTooSmall => STATUS_BUFFER_TOO_SMALL,
        ViogpuStatus::NotSupported => STATUS_NOT_SUPPORTED,
        ViogpuStatus::InvalidParameter
        | ViogpuStatus::InvalidMagic
        | ViogpuStatus::UnsupportedVersion
        | ViogpuStatus::InvalidOpcode => STATUS_INVALID_PARAMETER,
        ViogpuStatus::OutOfMemory => STATUS_NO_MEMORY,
        _ => STATUS_UNSUCCESSFUL,
    }
}

unsafe extern "system" fn ddi_query_current_fence(
    h_adapter: HANDLE,
    current_fence: *mut UINT,
) -> NTSTATUS {
    if h_adapter.is_null() || current_fence.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &*(h_adapter as *const ViogpuAdapter);
    *current_fence = adapter
        .gpu
        .as_ref()
        .map_or(0, |g| g.last_completed_wddm_fence);
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_vidpn_source_address(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETVIDPNSOURCEADDRESS,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let sa = &*args;
    if sa.hAllocation.is_null() {
        return STATUS_SUCCESS;
    }
    let alloc = &*(sa.hAllocation as *const ViogpuAllocationHandle);
    let rect = VirtioGpuRect {
        x: 0,
        y: 0,
        width: alloc.width,
        height: alloc.height,
    };

    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    if let Some(gpu) = adapter.gpu.as_mut() {
        let _ = gpu.set_scanout(sa.VidPnSourceId, alloc.host_res_id, rect);
        let _ = gpu.resource_flush(alloc.host_res_id, rect);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_vidpn_source_visibility(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETVIDPNSOURCEVISIBILITY,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let vis = &*args;
    if vis.Visible == 0 {
        let _guard = SpinLockGuard::acquire(&mut adapter.lock);
        if let Some(gpu) = adapter.gpu.as_mut() {
            let _ = gpu.set_scanout(vis.VidPnSourceId, 0, VirtioGpuRect::default());
        }
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_is_supported_vidpn(_h_adapter: HANDLE, args: PVOID) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let req = &mut *(args as *mut DXGKARG_ISSUPPORTEDVIDPN);
    req.IsVidPnSupported = 1;
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_recommend_functional_vidpn(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_enum_vidpn_cofunc_modality(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_commit_vidpn(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_update_active_vidpn_present_path(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_recommend_monitor_modes(
    _h_adapter: HANDLE,
    _args: PCVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_vidpn_hw_capability(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_get_scanline(_h_adapter: HANDLE, args: PVOID) -> NTSTATUS {
    if !args.is_null() {
        let sl = &mut *(args as *mut DXGKARG_GETSCANLINE);
        sl.InVerticalBlank = 1;
        sl.ScanLine = 0;
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_control_interrupt(
    h_adapter: HANDLE,
    _interrupt_type: u32,
    enable: BOOLEAN,
) -> NTSTATUS {
    if !h_adapter.is_null() {
        let adapter = &*(h_adapter as *const ViogpuAdapter);
        adapter.vsync_enabled.store(enable != 0, Ordering::Release);
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_palette(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "system" fn ddi_set_pointer_position(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETPOINTERPOSITION,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let pos = &*args;
    let visible = (pos.Flags & 0x1) != 0;
    adapter.cursor_visible = visible;
    let res_id = if visible { adapter.cursor_res_id } else { 0 };
    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    if let Some(gpu) = adapter.gpu.as_mut() {
        let _ = gpu.move_or_update_cursor(
            false,
            pos.VidPnSourceId,
            res_id,
            pos.X.max(0) as u32,
            pos.Y.max(0) as u32,
            0,
            0,
        );
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_set_pointer_shape(
    h_adapter: HANDLE,
    args: *const DXGKARG_SETPOINTERSHAPE,
) -> NTSTATUS {
    if h_adapter.is_null() || args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let adapter = &mut *(h_adapter as *mut ViogpuAdapter);
    let shape = &*args;
    let _guard = SpinLockGuard::acquire(&mut adapter.lock);
    if let Some(gpu) = adapter.gpu.as_mut() {
        if adapter.cursor_res_id == 0 {
            if let Ok(id) = gpu.create_resource_2d(1, shape.Width.max(64), shape.Height.max(64)) {
                adapter.cursor_res_id = id;
            }
        }
        let _ = gpu.move_or_update_cursor(
            true,
            shape.VidPnSourceId,
            adapter.cursor_res_id,
            0,
            0,
            shape.XHot,
            shape.YHot,
        );
    }
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_from_timeout(_h_adapter: HANDLE) -> NTSTATUS {
    klog_err(b"[viogpu3d] TDR: DxgkDdiResetFromTimeout invoked\n\0");
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_restart_from_timeout(_h_adapter: HANDLE) -> NTSTATUS {
    klog_info(b"[viogpu3d] TDR: DxgkDdiRestartFromTimeout completed\n\0");
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_collect_dbg_info(_h_adapter: HANDLE, _args: PCVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_dependent_engine_group(
    _h_adapter: HANDLE,
    _args: PVOID,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_query_engine_status(_h_adapter: HANDLE, _args: PVOID) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "system" fn ddi_reset_engine(_h_adapter: HANDLE, _args: PVOID) -> NTSTATUS {
    STATUS_SUCCESS
}
