//! Unit and live-VirGL D3D12 DDI handshake, command execution, query, and indirect draw tests.

#![allow(unused_imports)]

use core::ffi::c_void;
use core::mem::size_of;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use virtio_gpu_proto::format::{
    dxgi_format_surface_layout, DxgiFormat, PipeBindFlags, PipeBlendFactor, PipeBlendFunc,
    PipeClearFlags, PipeCompareFunc, PipeCullFace, PipeFormat, PipePolygonMode, PipePrimType,
    PipeShaderType, PipeStencilOp, PipeTexFilter, PipeTexMipFilter, PipeTexWrap, PipeTextureTarget,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuBox, VirtioGpuRect};
use virtio_gpu_proto::virgl::{
    VirglBlitInfo, VirglBlendState, VirglDrawVbo, VirglDsaState, VirglEncoder, VirglObjectType,
    VirglRasterizerState, VirglRtBlendState, VirglSamplerState, VirglScissor, VirglShaderBuffer,
    VirglStencilFace, VirglVertexBuffer, VirglVertexElement, VirglViewport, VIRGL_MAX_COLOR_BUFS,
};
use wddm_sys::d3d12_umd::*;
use wddm_sys::nt::{
    BOOL, DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, HANDLE, HRESULT, PVOID, RECT, SIZE_T, S_OK, UINT,
};
use wddm_sys::umd::{
    D3DDDICB_ALLOCATE, D3DDDICB_CREATECONTEXTVIRTUAL, D3DDDICB_DEALLOCATE2,
    D3DDDICB_QUERYADAPTERINFO, D3DDDI_ALLOCATIONINFO, D3DDDI_ALLOCATIONINFO2,
    D3DDDI_DEVICECALLBACKS, D3DKMT_HANDLE, DXGI1_1_DDI_BASE_FUNCTIONS, DXGI1_3_DDI_BASE_FUNCTIONS,
    DXGI1_4_DDI_BASE_FUNCTIONS, DXGI_DDI_ARG_BLT, DXGI_DDI_ARG_BLT1,
    DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT,
    DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT, DXGI_DDI_ARG_OFFERRESOURCES, DXGI_DDI_ARG_PRESENT,
    DXGI_DDI_ARG_PRESENT1, DXGI_DDI_ARG_QUERYRESOURCERESIDENCY, DXGI_DDI_ARG_RECLAIMRESOURCES,
    DXGI_DDI_ARG_RESOLVESHAREDRESOURCE, DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES,
    DXGI_DDI_ARG_TRIMRESIDENCYSET,
};

use crate::drv_slot;
use crate::dxbc_to_tgsi::translate_dxbc_to_tgsi_with_sigs;
use crate::format_caps::{compute_format_support_caps, compute_msaa_quality_levels};
use crate::kmt_mem;
use crate::transport::{
    escape_attach_resource, escape_create_context, escape_create_resource_3d_ex,
    escape_destroy_context, escape_destroy_resource, escape_detach_resource, escape_flush_scanout,
    escape_query_virgl_max_samples, escape_transfer_from_host_3d, escape_transfer_to_host_3d,
    escape_wait_fence, D3dkmtTransport, EscapeTransport, WddmCallbackTransport,
};
use crate::virgl_ctx;
use super::types::*;
use super::adapter::*;
use super::device::*;
use super::resource::*;
use super::cmdlist::*;
use super::dxgi::*;

    static LAST_SET_CMDLIST_TABLE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn mock_set_cmdlist_table(
        _h_cl: D3D12DDI_HRTCOMMANDLIST,
        h_tbl: D3D12DDI_HRTTABLE,
    ) {
        LAST_SET_CMDLIST_TABLE.store(h_tbl.handle as usize, Ordering::SeqCst);
    }

    #[test]
    fn open_adapter_12_full_ddi_handshake_and_command_execution() {
        unsafe {
            let mut adapter_funcs: D3D12DDI_ADAPTERFUNCS = core::mem::zeroed();
            let mut open_args = D3D12DDIARG_OPENADAPTER {
                hRTAdapter: D3D12DDI_HRTADAPTER::default(),
                hAdapter: D3D12DDI_HADAPTER::default(),
                pAdapterCallbacks: core::ptr::null(),
                pAdapterFuncs: &mut adapter_funcs,
            };
            assert_eq!(open_adapter_12(&mut open_args), S_OK);
            assert!(!open_args.hAdapter.pDrvPrivate.is_null());

            // 1. Supported DDI versions
            let mut count = 0u32;
            let get_vers = adapter_funcs.pfnGetSupportedVersions.unwrap();
            assert_eq!(get_vers(open_args.hAdapter, &mut count, core::ptr::null_mut()), S_OK);
            assert_eq!(count, 1);
            let mut ver = 0u64;
            assert_eq!(get_vers(open_args.hAdapter, &mut count, &mut ver), S_OK);
            assert_eq!(ver, D3D12DDI_SUPPORTED_0003);

            // 2. Mandatory R0 GetCaps checks (matching d3d12core.dll invariants)
            let get_caps = adapter_funcs.pfnGetCaps.unwrap();
            let mut mem_arch = D3D12DDI_MEMORY_ARCHITECTURE_CAPS::default();
            let cap_req = D3D12DDIARG_GETCAPS {
                Type: D3D12DDICAPS_TYPE_MEMORY_ARCHITECTURE,
                pInfo: core::ptr::null_mut(),
                pData: (&mut mem_arch as *mut _) as PVOID,
                DataSize: size_of::<D3D12DDI_MEMORY_ARCHITECTURE_CAPS>() as UINT,
            };
            assert_eq!(get_caps(open_args.hAdapter, &cap_req), S_OK);
            assert_eq!(mem_arch.UMA, 0);
            assert_eq!(mem_arch.IOCoherent, 1);
            assert_eq!(mem_arch.CacheCoherent, 0);

            let mut pipe_lvl = 0u32;
            let pipe_req = D3D12DDIARG_GETCAPS {
                Type: D3D12DDICAPS_TYPE_3DPIPELINESUPPORT,
                pInfo: core::ptr::null_mut(),
                pData: (&mut pipe_lvl as *mut _) as PVOID,
                DataSize: 4,
            };
            assert_eq!(get_caps(open_args.hAdapter, &pipe_req), S_OK);
            assert_eq!(pipe_lvl, D3D12DDI_3DPIPELINELEVEL_11_1);

            let mut opts = D3D12DDI_D3D12_OPTIONS_DATA_0003::default();
            let opts_req = D3D12DDIARG_GETCAPS {
                Type: D3D12DDICAPS_TYPE_D3D12_OPTIONS,
                pInfo: core::ptr::null_mut(),
                pData: (&mut opts as *mut _) as PVOID,
                DataSize: size_of::<D3D12DDI_D3D12_OPTIONS_DATA_0003>() as UINT,
            };
            assert_eq!(get_caps(open_args.hAdapter, &opts_req), S_OK);
            assert_eq!(opts.OutputMergerLogicOp, 1);
            assert_eq!(opts.ResourceBindingTier, D3D12DDI_RESOURCE_BINDING_TIER_1);
            assert_eq!(opts.ResourceHeapTier, D3D12DDI_RESOURCE_HEAP_TIER_2);

            let mut gpuva = D3D12DDI_GPUVA_CAPS_0004::default();
            let gpuva_req = D3D12DDIARG_GETCAPS {
                Type: D3D12DDICAPS_TYPE_GPUVA_CAPS,
                pInfo: core::ptr::null_mut(),
                pData: (&mut gpuva as *mut _) as PVOID,
                DataSize: 4,
            };
            assert_eq!(get_caps(open_args.hAdapter, &gpuva_req), S_OK);
            assert_eq!(gpuva.MaxGPUVirtualAddressBitsPerResource, 40);

            // 3. Fill all 4 DDI tables and verify saved hRTTable callback
            let fill_tbl = adapter_funcs.pfnFillDDITable.unwrap();
            let mut dev_funcs: D3D12DDI_DEVICE_FUNCS_CORE_0003 = core::mem::zeroed();
            let mut cl_funcs: D3D12DDI_COMMAND_LIST_FUNCS_3D_0003 = core::mem::zeroed();
            let mut cq_funcs: D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001 = core::mem::zeroed();
            let mut dxgi_funcs: DXGI1_4_DDI_BASE_FUNCTIONS = core::mem::zeroed();
            let fake_rt_tbl = D3D12DDI_HRTTABLE {
                handle: 0x1234_5678usize as PVOID,
            };
            assert_eq!(
                fill_tbl(
                    open_args.hAdapter,
                    D3D12DDI_TABLE_TYPE_DEVICE_CORE,
                    (&mut dev_funcs as *mut _) as PVOID,
                    size_of::<D3D12DDI_DEVICE_FUNCS_CORE_0003>(),
                    0,
                    D3D12DDI_HRTTABLE::default(),
                ),
                S_OK
            );
            assert_eq!(
                fill_tbl(
                    open_args.hAdapter,
                    D3D12DDI_TABLE_TYPE_COMMAND_LIST_3D,
                    (&mut cl_funcs as *mut _) as PVOID,
                    size_of::<D3D12DDI_COMMAND_LIST_FUNCS_3D_0003>(),
                    0,
                    fake_rt_tbl,
                ),
                S_OK
            );
            assert_eq!(
                fill_tbl(
                    open_args.hAdapter,
                    D3D12DDI_TABLE_TYPE_COMMAND_QUEUE_3D,
                    (&mut cq_funcs as *mut _) as PVOID,
                    size_of::<D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001>(),
                    0,
                    D3D12DDI_HRTTABLE::default(),
                ),
                S_OK
            );
            assert_eq!(
                fill_tbl(
                    open_args.hAdapter,
                    D3D12DDI_TABLE_TYPE_DXGI,
                    (&mut dxgi_funcs as *mut _) as PVOID,
                    size_of::<DXGI1_4_DDI_BASE_FUNCTIONS>(),
                    0,
                    D3D12DDI_HRTTABLE::default(),
                ),
                S_OK
            );

            // 4. CreateDevice + CommandList + Verify pfnSetCommandListDDITableCb
            let mut um_cbs: D3D12DDI_CORELAYER_DEVICECALLBACKS_0003 = core::mem::zeroed();
            um_cbs.pfnSetCommandListDDITableCb = Some(mock_set_cmdlist_table);
            let mut dev_storage: *mut D3D12Device = core::ptr::null_mut();
            let h_dev = D3D12DDI_HDEVICE {
                pDrvPrivate: (&mut dev_storage as *mut _) as PVOID,
            };
            let create_dev_args = D3D12DDIARG_CREATEDEVICE_0003 {
                hRTDevice: D3D12DDI_HRTDEVICE::default(),
                Interface: D3D12DDI_INTERFACE_VERSION,
                Version: D3D12DDI_BUILD_VERSION,
                pKTCallbacks: core::ptr::null(),
                hDrvDevice: h_dev,
                p12UMCallbacks: &um_cbs,
                Flags: 0,
            };
            assert_eq!(
                (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &create_dev_args),
                S_OK
            );

            LAST_SET_CMDLIST_TABLE.store(0, Ordering::SeqCst);
            let mut cl_storage: *mut D3D12CommandList = core::ptr::null_mut();
            let h_cl = D3D12DDI_HCOMMANDLIST {
                pDrvPrivate: (&mut cl_storage as *mut _) as PVOID,
            };
            let cl_args = D3D12DDIARG_CREATE_COMMAND_LIST_0001 {
                hDrvCommandList: h_cl,
                hRTCommandList: D3D12DDI_HRTCOMMANDLIST {
                    handle: 0xDEADusize as PVOID,
                },
                hDrvCommandAllocator: D3D12DDI_HCOMMANDALLOCATOR::default(),
                Type: 0,
                QueueFlags: 1,
                ID: 1,
                CommandListFlags: 0,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_command_list(h_dev, &cl_args), S_OK);
            assert_eq!(LAST_SET_CMDLIST_TABLE.load(Ordering::SeqCst), 0x1234_5678);

            // 5. Verify format support & MSAA consistency (depth SRV-only 21/46 must NOT claim MSAA_RT)
            let mut bgra_caps = 0u32;
            d3d12_check_format_support(h_dev, DxgiFormat::B8G8R8A8Unorm as u32, &mut bgra_caps);
            assert_ne!(bgra_caps & D3D12DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET, 0);
            let mut d24_srv_caps = 0u32;
            d3d12_check_format_support(h_dev, 46, &mut d24_srv_caps);
            assert_eq!(d24_srv_caps & D3D12DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET, 0);
            let mut d24_srv_q4 = 99u32;
            d3d12_check_msaa_levels(h_dev, 46, 4, 0, &mut d24_srv_q4);
            assert_eq!(d24_srv_q4, 0);

            // 6. Heap/Resource creation, MapHeap, DescriptorHeap, CopyDescriptors, SignalFence
            let mut heap_storage: *mut D3D12Heap = core::ptr::null_mut();
            let mut res_storage: *mut D3D12Resource = core::ptr::null_mut();
            let h_heap = D3D12DDI_HHEAP {
                pDrvPrivate: (&mut heap_storage as *mut _) as PVOID,
            };
            let h_res = D3D12DDI_HRESOURCE {
                pDrvPrivate: (&mut res_storage as *mut _) as PVOID,
            };
            let heap_desc = D3D12DDIARG_CREATEHEAP_0001 {
                ByteSize: 65536,
                Alignment: 65536,
                MemoryPool: D3D12DDI_MEMORY_POOL_L0,
                CPUPageProperty: D3D12DDI_CPU_PAGE_PROPERTY_WRITE_BACK,
                Flags: 0,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let res_desc = D3D12DDIARG_CREATERESOURCE_0003 {
                ReuseBufferGPUVA: D3D12DDIARG_BUFFER_PLACEMENT::default(),
                ResourceType: D3D12DDI_RT_BUFFER,
                Width: 256 * 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 0,
                SampleDesc: wddm_sys::umd::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12DDI_TL_ROW_MAJOR,
                Flags: 0,
                InitialResourceState: 0,
                pRowMajorLayout: core::ptr::null(),
            };
            assert_eq!(
                d3d12_create_heap_and_resource(
                    h_dev,
                    &heap_desc,
                    h_heap,
                    D3D12DDI_HRTRESOURCE::default(),
                    &res_desc,
                    core::ptr::null(),
                    h_res,
                ),
                S_OK
            );
            let mut mapped: PVOID = core::ptr::null_mut();
            assert_eq!(d3d12_map_heap(h_dev, h_heap, &mut mapped), S_OK);
            assert!(!mapped.is_null());
            assert_ne!(d3d12_check_resource_virtual_address(h_dev, h_res), 0);

            // Create 64x64 R8G8B8A8_UNORM RenderTarget + RTV DescriptorHeap + Clear + CopyTextureRegion
            let mut rt_heap_storage: *mut D3D12Heap = core::ptr::null_mut();
            let mut rt_res_storage: *mut D3D12Resource = core::ptr::null_mut();
            let h_rt_heap = D3D12DDI_HHEAP {
                pDrvPrivate: (&mut rt_heap_storage as *mut _) as PVOID,
            };
            let h_rt_res = D3D12DDI_HRESOURCE {
                pDrvPrivate: (&mut rt_res_storage as *mut _) as PVOID,
            };
            let rt_heap_desc = D3D12DDIARG_CREATEHEAP_0001 {
                ByteSize: 65536,
                Alignment: 65536,
                MemoryPool: D3D12DDI_MEMORY_POOL_L1,
                CPUPageProperty: D3D12DDI_CPU_PAGE_PROPERTY_NOT_AVAILABLE,
                Flags: 0,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let rt_res_desc = D3D12DDIARG_CREATERESOURCE_0003 {
                ReuseBufferGPUVA: D3D12DDIARG_BUFFER_PLACEMENT::default(),
                ResourceType: D3D12DDI_RT_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DxgiFormat::R8G8B8A8Unorm as u32,
                SampleDesc: wddm_sys::umd::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12DDI_TL_UNDEFINED,
                Flags: D3D12DDI_RESOURCE_FLAG_0003_RENDER_TARGET,
                InitialResourceState: 0,
                pRowMajorLayout: core::ptr::null(),
            };
            assert_eq!(
                d3d12_create_heap_and_resource(
                    h_dev,
                    &rt_heap_desc,
                    h_rt_heap,
                    D3D12DDI_HRTRESOURCE::default(),
                    &rt_res_desc,
                    core::ptr::null(),
                    h_rt_res,
                ),
                S_OK
            );

            let mut dh_storage: *mut D3D12DescriptorHeap = core::ptr::null_mut();
            let h_dh = D3D12DDI_HDESCRIPTORHEAP {
                pDrvPrivate: (&mut dh_storage as *mut _) as PVOID,
            };
            let dh_args = D3D12DDIARG_CREATE_DESCRIPTOR_HEAP_0001 {
                Type: D3D12DDI_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 2,
                Flags: 0,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_descriptor_heap(h_dev, &dh_args, h_dh), S_OK);
            let rtv_cpu = d3d12_get_cpu_descriptor_handle_for_heap_start(h_dev, h_dh);
            assert_ne!(rtv_cpu.ptr, 0);
            let rtv_args = D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002 {
                hDrvResource: h_rt_res,
                Format: DxgiFormat::R8G8B8A8Unorm as u32,
                ResourceDimension: D3D12DDI_RD_TEXTURE2D,
                u: D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002_UNION {
                    Tex2D: D3D12DDIARG_TEX2D_RENDER_TARGET_VIEW_0002 {
                        MipSlice: 0,
                        FirstArraySlice: 0,
                        ArraySize: 1,
                        PlaneSlice: 0,
                    },
                },
            };
            d3d12_create_rtv(h_dev, &rtv_args, rtv_cpu);

            let mut cq_storage: *mut D3D12CommandQueue = core::ptr::null_mut();
            let h_cq = D3D12DDI_HCOMMANDQUEUE {
                pDrvPrivate: (&mut cq_storage as *mut _) as PVOID,
            };
            let cq_args = D3D12DDIARG_CREATECOMMANDQUEUE_0001 {
                hDrvCommandQueue: h_cq,
                hRTCommandQueue: D3D12DDI_HRTCOMMANDQUEUE::default(),
                QueueFlags: 1,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_command_queue(h_dev, &cq_args), S_OK);

            // Record ClearRTV + CopyTextureRegion (RT -> CPU Readback buffer) and ExecuteCommandLists
            let clear_rgba = [0.25f32, 0.5f32, 0.75f32, 1.0f32];
            d3d12_cl_clear_rtv(h_cl, rtv_cpu, &clear_rgba, 0, core::ptr::null());
            let dst_place = D3D12DDIARG_BUFFER_PLACEMENT {
                UMD: D3D12DDIARG_HRESOURCE_PLACEMENT {
                    hResource: h_res,
                    Offset: 0,
                },
            };
            let dst_pitched = D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT {
                Format: DxgiFormat::R8G8B8A8Unorm as u32,
                PhysicalWidth: 64,
                PhysicalHeight: 64,
                PhysicalDepth: 1,
                Pitch: 256,
                SlicePitch: 256 * 64,
            };
            let dst_layout = D3D12DDIARG_PLACED_RESOURCE {
                Layout: D3D12DDI_TL_ROW_MAJOR,
                pLayout: (&dst_pitched as *const _) as *const core::ffi::c_void,
            };
            let src_place = D3D12DDIARG_BUFFER_PLACEMENT {
                UMD: D3D12DDIARG_HRESOURCE_PLACEMENT {
                    hResource: h_rt_res,
                    Offset: 0,
                },
            };
            let src_layout = D3D12DDIARG_PLACED_RESOURCE {
                Layout: D3D12DDI_TL_UNDEFINED,
                pLayout: core::ptr::null(),
            };
            d3d12_cl_copy_texture_region(
                h_cl,
                &dst_place,
                dst_layout,
                0,
                0,
                0,
                &src_place,
                src_layout,
                core::ptr::null(),
            );
            d3d12_cl_close(h_cl);
            let cl_arr = [h_cl];
            d3d12_cq_execute_command_lists(h_cq, 1, cl_arr.as_ptr());

            let mut fence_storage: *mut D3D12Fence = core::ptr::null_mut();
            let h_fence = D3D12DDI_HFENCE {
                pDrvPrivate: (&mut fence_storage as *mut _) as PVOID,
            };
            assert_eq!(d3d12_create_fence(h_dev, h_fence, core::ptr::null()), S_OK);
            let mut fop = D3D12DDIARG_FENCE_OPERATION {
                Fence: h_fence,
                Value: 42,
                PhysicalAdapterMask: 0,
            };
            d3d12_cq_signal_fence(h_cq, &mut fop);
            assert_eq!(fop.PhysicalAdapterMask, 1);

            // If live VirGL host GPU is attached (ctx_id != 0), verify exact GPU-cleared RGBA pixels!
            let has_live_gpu = get_dev(h_dev)
                .and_then(|d| d.gpu.lock().ok().map(|g| g.ctx_id != 0))
                .unwrap_or(false);
            if has_live_gpu {
                let px = core::slice::from_raw_parts(mapped as *const u8, 4);
                assert!(
                    (px[0] as i32 - 64).abs() <= 2
                        && (px[1] as i32 - 128).abs() <= 2
                        && (px[2] as i32 - 191).abs() <= 2
                        && px[3] >= 253,
                    "Expected GPU-cleared RGBA ~(64,128,191,255), got {:?}",
                    px
                );
            }

            d3d12_destroy_fence(h_dev, h_fence);
            d3d12_destroy_command_queue(h_dev, h_cq);
            d3d12_destroy_descriptor_heap(h_dev, h_dh);
            d3d12_destroy_heap_and_resource(h_dev, h_rt_heap, h_rt_res);
            d3d12_destroy_heap_and_resource(h_dev, h_heap, h_res);
            d3d12_destroy_command_list(h_dev, h_cl);
            (adapter_funcs.pfnDestroyDevice.unwrap())(h_dev);
            assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
        }
    }

    #[test]
    fn d3d12_execute_indirect_and_query_heap_resolve_work() {
        unsafe {
            let mut adapter_funcs: D3D12DDI_ADAPTERFUNCS = core::mem::zeroed();
            let mut open_args = D3D12DDIARG_OPENADAPTER {
                hRTAdapter: D3D12DDI_HRTADAPTER::default(),
                hAdapter: D3D12DDI_HADAPTER::default(),
                pAdapterCallbacks: core::ptr::null(),
                pAdapterFuncs: &mut adapter_funcs,
            };
            assert_eq!(open_adapter_12(&mut open_args), S_OK);

            let mut dev_storage: *mut D3D12Device = core::ptr::null_mut();
            let h_dev = D3D12DDI_HDEVICE {
                pDrvPrivate: (&mut dev_storage as *mut _) as PVOID,
            };
            let create_dev_args = D3D12DDIARG_CREATEDEVICE_0003 {
                hRTDevice: D3D12DDI_HRTDEVICE::default(),
                Interface: D3D12DDI_INTERFACE_VERSION,
                Version: D3D12DDI_BUILD_VERSION,
                pKTCallbacks: core::ptr::null(),
                hDrvDevice: h_dev,
                p12UMCallbacks: core::ptr::null(),
                Flags: 0,
            };
            assert_eq!(
                (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &create_dev_args),
                S_OK
            );

            // Create CommandQueue + CommandList
            let mut cq_storage: *mut D3D12CommandQueue = core::ptr::null_mut();
            let h_cq = D3D12DDI_HCOMMANDQUEUE {
                pDrvPrivate: (&mut cq_storage as *mut _) as PVOID,
            };
            let cq_args = D3D12DDIARG_CREATECOMMANDQUEUE_0001 {
                hDrvCommandQueue: h_cq,
                hRTCommandQueue: D3D12DDI_HRTCOMMANDQUEUE::default(),
                QueueFlags: 1,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_command_queue(h_dev, &cq_args), S_OK);

            let mut cl_storage: *mut D3D12CommandList = core::ptr::null_mut();
            let h_cl = D3D12DDI_HCOMMANDLIST {
                pDrvPrivate: (&mut cl_storage as *mut _) as PVOID,
            };
            let cl_args = D3D12DDIARG_CREATE_COMMAND_LIST_0001 {
                hDrvCommandList: h_cl,
                hRTCommandList: D3D12DDI_HRTCOMMANDLIST::default(),
                hDrvCommandAllocator: D3D12DDI_HCOMMANDALLOCATOR::default(),
                Type: 0,
                QueueFlags: 1,
                ID: 1,
                CommandListFlags: 0,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_command_list(h_dev, &cl_args), S_OK);

            // Create CPU-visible buffer for indirect args + query readback
            let mut heap_storage: *mut D3D12Heap = core::ptr::null_mut();
            let mut res_storage: *mut D3D12Resource = core::ptr::null_mut();
            let h_heap = D3D12DDI_HHEAP {
                pDrvPrivate: (&mut heap_storage as *mut _) as PVOID,
            };
            let h_res = D3D12DDI_HRESOURCE {
                pDrvPrivate: (&mut res_storage as *mut _) as PVOID,
            };
            let heap_desc = D3D12DDIARG_CREATEHEAP_0001 {
                ByteSize: 65536,
                Alignment: 65536,
                MemoryPool: D3D12DDI_MEMORY_POOL_L0,
                CPUPageProperty: D3D12DDI_CPU_PAGE_PROPERTY_WRITE_BACK,
                Flags: 0,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let res_desc = D3D12DDIARG_CREATERESOURCE_0003 {
                ReuseBufferGPUVA: D3D12DDIARG_BUFFER_PLACEMENT::default(),
                ResourceType: D3D12DDI_RT_BUFFER,
                Width: 4096,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 0,
                SampleDesc: wddm_sys::umd::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12DDI_TL_ROW_MAJOR,
                Flags: 0,
                InitialResourceState: 0,
                pRowMajorLayout: core::ptr::null(),
            };
            assert_eq!(
                d3d12_create_heap_and_resource(
                    h_dev,
                    &heap_desc,
                    h_heap,
                    D3D12DDI_HRTRESOURCE::default(),
                    &res_desc,
                    core::ptr::null(),
                    h_res,
                ),
                S_OK
            );
            let mut mapped: PVOID = core::ptr::null_mut();
            assert_eq!(d3d12_map_heap(h_dev, h_heap, &mut mapped), S_OK);
            let words = core::slice::from_raw_parts_mut(mapped as *mut u32, 64);
            // Offset 0: DrawInstanced indirect args = (vertex_count=3, instance_count=1, start_v=0, start_i=0)
            words[0] = 3;
            words[1] = 1;
            words[2] = 0;
            words[3] = 0;
            // Offset 64: indirect count = 1
            words[16] = 1;

            // Create CommandSignature (DRAW) and QueryHeap (TIMESTAMP + OCCLUSION)
            let arg_desc = D3D12DDI_INDIRECT_ARGUMENT_DESC {
                Type: D3D12DDI_INDIRECT_ARGUMENT_TYPE_DRAW,
                u: D3D12DDI_INDIRECT_ARGUMENT_DESC_UNION { Slot: 0 },
            };
            let sig_args = D3D12DDIARG_CREATE_COMMAND_SIGNATURE_0001 {
                ByteStride: 16,
                NumArgumentDescs: 1,
                pArgumentDescs: &arg_desc,
                hRootSignature: D3D12DDI_HROOTSIGNATURE::default(),
                NodeMask: 1,
            };
            let mut sig_storage: *mut D3D12CommandSignature = core::ptr::null_mut();
            let h_sig = D3D12DDI_HCOMMANDSIGNATURE {
                pDrvPrivate: (&mut sig_storage as *mut _) as PVOID,
            };
            assert_eq!(d3d12_create_command_signature(h_dev, &sig_args, h_sig), S_OK);

            let mut qh_storage: *mut D3D12QueryHeap = core::ptr::null_mut();
            let h_qh = D3D12DDI_HQUERYHEAP {
                pDrvPrivate: (&mut qh_storage as *mut _) as PVOID,
            };
            let qh_args = D3D12DDIARG_CREATE_QUERY_HEAP_0001 {
                Type: D3D12DDI_QUERY_TYPE_TIMESTAMP,
                Count: 4,
                NodeMask: 1,
            };
            assert_eq!(d3d12_create_query_heap(h_dev, &qh_args, h_qh), S_OK);

            // Record Timestamp 0 -> ExecuteIndirect -> Timestamp 1 + Occlusion 2 -> ResolveQueryData
            d3d12_cl_end_query(h_cl, h_qh, D3D12DDI_QUERY_TYPE_TIMESTAMP, 0);
            d3d12_cl_execute_indirect(
                h_cl,
                h_sig,
                4,
                D3D12DDIARG_BUFFER_PLACEMENT {
                    UMD: D3D12DDIARG_HRESOURCE_PLACEMENT {
                        hResource: h_res,
                        Offset: 0,
                    },
                },
                D3D12DDIARG_BUFFER_PLACEMENT {
                    UMD: D3D12DDIARG_HRESOURCE_PLACEMENT {
                        hResource: h_res,
                        Offset: 64,
                    },
                },
            );
            d3d12_cl_end_query(h_cl, h_qh, D3D12DDI_QUERY_TYPE_TIMESTAMP, 1);
            d3d12_cl_begin_query(h_cl, h_qh, D3D12DDI_QUERY_TYPE_OCCLUSION, 2);
            d3d12_cl_end_query(h_cl, h_qh, D3D12DDI_QUERY_TYPE_OCCLUSION, 2);
            d3d12_cl_resolve_query_data(h_cl, h_qh, D3D12DDI_QUERY_TYPE_TIMESTAMP, 0, 2, h_res, 128);
            d3d12_cl_resolve_query_data(h_cl, h_qh, D3D12DDI_QUERY_TYPE_OCCLUSION, 2, 1, h_res, 144);
            d3d12_cl_close(h_cl);

            let cls = [h_cl];
            d3d12_cq_execute_command_lists(h_cq, 1, cls.as_ptr());

            let q_out = core::slice::from_raw_parts((mapped as *const u8).add(128) as *const u64, 3);
            assert!(q_out[0] > 0, "Expected non-zero timestamp 0, got {}", q_out[0]);
            assert!(q_out[1] >= q_out[0], "Expected monotonic timestamps: {:?}", q_out);
            assert_eq!(q_out[2], 1, "Expected resolved occlusion sample count == 1");

            d3d12_destroy_query_heap(h_dev, h_qh);
            d3d12_destroy_command_signature(h_dev, h_sig);
            d3d12_destroy_heap_and_resource(h_dev, h_heap, h_res);
            d3d12_destroy_command_list(h_dev, h_cl);
            d3d12_destroy_command_queue(h_dev, h_cq);
            (adapter_funcs.pfnDestroyDevice.unwrap())(h_dev);
            assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
        }
    }
