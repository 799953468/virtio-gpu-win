//! D3D12 Adapter bootstrap (`OpenAdapter12`), caps reporting, DDI table filling, and device lifecycle.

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
use super::device::*;
use super::resource::*;
use super::cmdlist::*;
use super::dxgi::*;

// ---------------------------------------------------------------------------
// Public Entry Point: `OpenAdapter12`
// ---------------------------------------------------------------------------

pub unsafe fn open_adapter_12(args: *mut D3D12DDIARG_OPENADAPTER) -> HRESULT {
    if args.is_null() || (*args).pAdapterFuncs.is_null() {
        return E_INVALIDARG;
    }

    if d3d12_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] OpenAdapter12: hRTAdapter={:p} cbs={:p}",
            (*args).hRTAdapter.handle,
            (*args).pAdapterCallbacks
        );
    }

    if !(*args).pAdapterCallbacks.is_null() {
        if !should_enable_virgl_d3d12_for_process() {
            return DXGI_ERROR_UNSUPPORTED;
        }
        let mut has_virgl = false;
        let cbs = &*(*args).pAdapterCallbacks;
        if let Some(qcb) = cbs.pfnQueryAdapterInfoCb {
            let mut caps: viogpu_abi::ViogpuEscapeAdapterCaps = core::mem::zeroed();
            let mut qinfo = D3DDDICB_QUERYADAPTERINFO {
                pPrivateDriverData: (&mut caps as *mut viogpu_abi::ViogpuEscapeAdapterCaps) as PVOID,
                PrivateDriverDataSize: size_of::<viogpu_abi::ViogpuEscapeAdapterCaps>() as UINT,
            };
            if qcb((*args).hRTAdapter.handle, &mut qinfo) == S_OK {
                has_virgl = (caps.cap_flags & viogpu_abi::adapter_cap_flags::VIRGL_3D) != 0;
            }
        } else {
            has_virgl = D3dkmtTransport::open_first_viogpu()
                .map(|(_, caps)| (caps.cap_flags & viogpu_abi::adapter_cap_flags::VIRGL_3D) != 0)
                .unwrap_or(false);
        }
        if !has_virgl {
            return DXGI_ERROR_UNSUPPORTED;
        }
    }

    let adapter = Box::new(D3D12Adapter {
        h_rt_adapter: (*args).hRTAdapter,
        _callbacks: (*args).pAdapterCallbacks,
        shared: Arc::new(D3D12AdapterShared {
            cmdlist_hrt_table: AtomicUsize::new(0),
        }),
    });
    (*args).hAdapter = D3D12DDI_HADAPTER {
        pDrvPrivate: Box::into_raw(adapter) as PVOID,
    };

    let funcs = &mut *(*args).pAdapterFuncs;
    funcs.pfnCalcPrivateDeviceSize = Some(d3d12_calc_private_device_size);
    funcs.pfnCreateDevice = Some(d3d12_create_device);
    funcs.pfnCloseAdapter = Some(d3d12_close_adapter);
    funcs.pfnGetSupportedVersions = Some(d3d12_get_supported_versions);
    funcs.pfnGetCaps = Some(d3d12_get_caps);
    funcs.pfnGetOptionalDDITables = Some(d3d12_get_optional_ddi_tables);
    funcs.pfnFillDDITable = Some(d3d12_fill_ddi_table);
    funcs.pfnDestroyDevice = Some(d3d12_destroy_device);

    S_OK
}

// ---------------------------------------------------------------------------
// Adapter Functions (`D3D12DDI_ADAPTERFUNCS`)
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_calc_private_device_size(
    _h_adapter: D3D12DDI_HADAPTER,
    _args: *const D3D12DDIARG_CALCPRIVATEDEVICESIZE,
) -> SIZE_T {
    size_of::<*mut D3D12Device>()
}

pub(super) unsafe extern "system" fn d3d12_close_adapter(h_adapter: D3D12DDI_HADAPTER) -> HRESULT {
    if !h_adapter.pDrvPrivate.is_null() {
        drop(Box::from_raw(h_adapter.pDrvPrivate as *mut D3D12Adapter));
    }
    S_OK
}

pub(super) const SUPPORTED_D3D12_VERSIONS: [u64; 1] = [D3D12DDI_SUPPORTED_0003];

pub(super) unsafe extern "system" fn d3d12_get_supported_versions(
    _h_adapter: D3D12DDI_HADAPTER,
    entries: *mut u32,
    versions: *mut u64,
) -> HRESULT {
    if entries.is_null() {
        return E_INVALIDARG;
    }
    if versions.is_null() {
        *entries = SUPPORTED_D3D12_VERSIONS.len() as u32;
        return S_OK;
    }
    let count = (*entries as usize).min(SUPPORTED_D3D12_VERSIONS.len());
    for i in 0..count {
        *versions.add(i) = SUPPORTED_D3D12_VERSIONS[i];
    }
    *entries = count as u32;
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_get_caps(
    _h_adapter: D3D12DDI_HADAPTER,
    args: *const D3D12DDIARG_GETCAPS,
) -> HRESULT {
    if args.is_null() {
        return E_INVALIDARG;
    }
    let q = &*args;
    if d3d12_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] D3D12 GetCaps: Type={} pInfo={:p} DataSize={}",
            q.Type, q.pInfo, q.DataSize
        );
    }
    if q.pData.is_null() || q.DataSize == 0 {
        return E_INVALIDARG;
    }
    let sz = q.DataSize as usize;
    core::ptr::write_bytes(q.pData as *mut u8, 0, sz);

    match q.Type {
        D3D12DDICAPS_TYPE_TEXTURE_LAYOUT => {
            if q.pInfo.is_null() {
                if sz >= size_of::<D3D12DDI_TEXTURE_LAYOUT_CAPS_0001>() {
                    *(q.pData as *mut D3D12DDI_TEXTURE_LAYOUT_CAPS_0001) =
                        D3D12DDI_TEXTURE_LAYOUT_CAPS_0001 {
                            DeviceDependentLayoutCount: 0,
                            DeviceDependentSwizzleCount: 0,
                            Supports64KStandardSwizzle: 0,
                            SupportsRowMajorTexture: 0,
                        };
                    S_OK
                } else if sz >= size_of::<D3D12DDI_TEXTURE_LAYOUT_CAPS>() {
                    *(q.pData as *mut D3D12DDI_TEXTURE_LAYOUT_CAPS) = D3D12DDI_TEXTURE_LAYOUT_CAPS {
                        DeviceDependentLayoutCount: 0,
                        DeviceDependentSwizzleCount: 0,
                        Supports64KStandardSwizzle: 0,
                    };
                    S_OK
                } else {
                    E_INVALIDARG
                }
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_TEXTURE_LAYOUT1 => {
            if q.pInfo.is_null() && sz >= size_of::<D3D12DDI_TEXTURE_LAYOUT_CAPS_0001>() {
                *(q.pData as *mut D3D12DDI_TEXTURE_LAYOUT_CAPS_0001) =
                    D3D12DDI_TEXTURE_LAYOUT_CAPS_0001 {
                        DeviceDependentLayoutCount: 0,
                        DeviceDependentSwizzleCount: 0,
                        Supports64KStandardSwizzle: 0,
                        SupportsRowMajorTexture: 0,
                    };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_MEMORY_ARCHITECTURE => {
            if sz >= size_of::<D3D12DDI_MEMORY_ARCHITECTURE_CAPS>() {
                // `d3d12core.dll` mandates `IOCoherent == TRUE` on x86/x64 PCIe adapters and
                // `CacheCoherent == FALSE` when `UMA == FALSE`.
                *(q.pData as *mut D3D12DDI_MEMORY_ARCHITECTURE_CAPS) =
                    D3D12DDI_MEMORY_ARCHITECTURE_CAPS {
                        UMA: 0,
                        IOCoherent: 1,
                        CacheCoherent: 0,
                    };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_TEXTURE_LAYOUT_SETS => {
            if sz >= size_of::<D3D12DDI_ROW_MAJOR_LAYOUT_CAPS>() {
                *(q.pData as *mut D3D12DDI_ROW_MAJOR_LAYOUT_CAPS) = D3D12DDI_ROW_MAJOR_LAYOUT_CAPS {
                    SubCaps: [
                        D3D12DDI_ROW_MAJOR_LAYOUT_SUB_CAPS {
                            MaxElementSize: 16,
                            BaseOffsetAlignment: 512,
                            PitchAlignment: 256,
                            DepthPitchAlignment: 512,
                        },
                        D3D12DDI_ROW_MAJOR_LAYOUT_SUB_CAPS::default(),
                    ],
                    Flags: D3D12DDI_ROW_MAJOR_LAYOUT_FLAG_NONE,
                };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_SHADER => {
            if sz >= size_of::<D3D12DDI_SHADER_CAPS_0003>() {
                *(q.pData as *mut D3D12DDI_SHADER_CAPS_0003) = D3D12DDI_SHADER_CAPS_0003 {
                    MinPrecision: 0,
                    Doubles: 0,
                    ShaderSpecifiedStencilRef: 0,
                    TypedUAVLoadAdditionalFormats: 1,
                    ROVs: 0,
                };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_ARCHITECTURE_INFO => {
            if sz >= size_of::<D3D12DDI_ARCHITECTURE_INFO_DATA>() {
                *(q.pData as *mut D3D12DDI_ARCHITECTURE_INFO_DATA) =
                    D3D12DDI_ARCHITECTURE_INFO_DATA {
                        TileBasedDeferredRenderer: 0,
                    };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_D3D12_OPTIONS => {
            if sz >= size_of::<D3D12DDI_D3D12_OPTIONS_DATA_0003>() {
                *(q.pData as *mut D3D12DDI_D3D12_OPTIONS_DATA_0003) =
                    D3D12DDI_D3D12_OPTIONS_DATA_0003 {
                        ResourceBindingTier: D3D12DDI_RESOURCE_BINDING_TIER_1,
                        ConservativeRasterizationTier: 0,
                        TiledResourcesTier: 0,
                        CrossNodeSharingTier: 0,
                        VPAndRTArrayIndexFromAnyShaderFeedingRasterizerSupportedWithoutGSEmulation: 0,
                        OutputMergerLogicOp: 1, // Mandatory for FL 11_1
                        ResourceHeapTier: D3D12DDI_RESOURCE_HEAP_TIER_2,
                    };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_3DPIPELINESUPPORT => {
            if sz >= 4 {
                *(q.pData as *mut UINT) = D3D12DDI_3DPIPELINELEVEL_11_1;
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        D3D12DDICAPS_TYPE_GPUVA_CAPS => {
            if sz >= size_of::<D3D12DDI_GPUVA_CAPS_0004>() {
                *(q.pData as *mut D3D12DDI_GPUVA_CAPS_0004) = D3D12DDI_GPUVA_CAPS_0004 {
                    MaxGPUVirtualAddressBitsPerResource: 40,
                };
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        _ => DXGI_ERROR_UNSUPPORTED,
    }
}

pub(super) unsafe extern "system" fn d3d12_get_optional_ddi_tables(
    _h_adapter: D3D12DDI_HADAPTER,
    pu_entries: *mut u32,
    _p_requests: *mut D3D12DDI_TABLE_REQUEST,
) -> HRESULT {
    if pu_entries.is_null() {
        return E_INVALIDARG;
    }
    *pu_entries = 0;
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_fill_ddi_table(
    h_adapter: D3D12DDI_HADAPTER,
    table_type: UINT,
    p_table: PVOID,
    table_size: SIZE_T,
    _table_num: UINT,
    h_rt_table: D3D12DDI_HRTTABLE,
) -> HRESULT {
    if p_table.is_null() {
        return E_INVALIDARG;
    }
    if d3d12_trace_enabled() {
        eprintln!(
            "[viogpu3d_umd] D3D12 FillDDITable: type={table_type} size={table_size} hRTTable={:p}",
            h_rt_table.handle
        );
    }
    match table_type {
        D3D12DDI_TABLE_TYPE_DEVICE_CORE => {
            if table_size < size_of::<D3D12DDI_DEVICE_FUNCS_CORE_0003>() {
                return E_INVALIDARG;
            }
            let f = &mut *(p_table as *mut D3D12DDI_DEVICE_FUNCS_CORE_0003);
            *f = D3D12DDI_DEVICE_FUNCS_CORE_0003 {
                pfnCheckFormatSupport: d3d12_check_format_support as PVOID,
                pfnCheckMultisampleQualityLevels: d3d12_check_msaa_levels as PVOID,
                pfnGetMipPacking: d3d12_get_mip_packing as PVOID,
                pfnCalcPrivateElementLayoutSize: d3d12_calc_private_element_layout_size as PVOID,
                pfnCreateElementLayout: d3d12_create_element_layout as PVOID,
                pfnDestroyElementLayout: d3d12_destroy_element_layout as PVOID,
                pfnCalcPrivateBlendStateSize: d3d12_calc_private_state_size as PVOID,
                pfnCreateBlendState: d3d12_create_blend_state as PVOID,
                pfnDestroyBlendState: d3d12_destroy_state_obj as PVOID,
                pfnCalcPrivateDepthStencilStateSize: d3d12_calc_private_state_size as PVOID,
                pfnCreateDepthStencilState: d3d12_create_depth_stencil_state as PVOID,
                pfnDestroyDepthStencilState: d3d12_destroy_state_obj as PVOID,
                pfnCalcPrivateRasterizerStateSize: d3d12_calc_private_state_size as PVOID,
                pfnCreateRasterizerState: d3d12_create_rasterizer_state as PVOID,
                pfnDestroyRasterizerState: d3d12_destroy_state_obj as PVOID,
                pfnCalcPrivateShaderSize: d3d12_calc_private_shader_size as PVOID,
                pfnCreateVertexShader: d3d12_create_vertex_shader as PVOID,
                pfnCreatePixelShader: d3d12_create_pixel_shader as PVOID,
                pfnCreateGeometryShader: d3d12_create_geometry_shader as PVOID,
                pfnCreateComputeShader: d3d12_create_compute_shader as PVOID,
                pfnCalcPrivateGeometryShaderWithStreamOutput: d3d12_calc_private_gs_so_size
                    as PVOID,
                pfnCreateGeometryShaderWithStreamOutput: d3d12_create_gs_so as PVOID,
                pfnCalcPrivateTessellationShaderSize: d3d12_calc_private_tess_shader_size as PVOID,
                pfnCreateHullShader: d3d12_create_hull_shader as PVOID,
                pfnCreateDomainShader: d3d12_create_domain_shader as PVOID,
                pfnDestroyShader: d3d12_destroy_shader as PVOID,
                pfnCalcPrivateCommandQueueSize: d3d12_calc_private_command_queue_size as PVOID,
                pfnCreateCommandQueue: d3d12_create_command_queue as PVOID,
                pfnDestroyCommandQueue: d3d12_destroy_command_queue as PVOID,
                pfnCalcPrivateCommandAllocatorSize: d3d12_calc_private_command_allocator_size
                    as PVOID,
                pfnCreateCommandAllocator: d3d12_create_command_allocator as PVOID,
                pfnDestroyCommandAllocator: d3d12_destroy_command_allocator as PVOID,
                pfnResetCommandAllocator: d3d12_reset_command_allocator as PVOID,
                pfnCalcPrivatePipelineStateSize: d3d12_calc_private_pipeline_state_size as PVOID,
                pfnCreatePipelineState: d3d12_create_pipeline_state as PVOID,
                pfnDestroyPipelineState: d3d12_destroy_pipeline_state as PVOID,
                pfnCalcPrivateCommandListSize: d3d12_calc_private_command_list_size as PVOID,
                pfnCreateCommandList: d3d12_create_command_list as PVOID,
                pfnDestroyCommandList: d3d12_destroy_command_list as PVOID,
                pfnCalcPrivateFenceSize: d3d12_calc_private_fence_size as PVOID,
                pfnCreateFence: d3d12_create_fence as PVOID,
                pfnDestroyFence: d3d12_destroy_fence as PVOID,
                pfnCalcPrivateDescriptorHeapSize: d3d12_calc_private_descriptor_heap_size as PVOID,
                pfnCreateDescriptorHeap: d3d12_create_descriptor_heap as PVOID,
                pfnDestroyDescriptorHeap: d3d12_destroy_descriptor_heap as PVOID,
                pfnGetDescriptorSizeInBytes: d3d12_get_descriptor_size_in_bytes as PVOID,
                pfnGetCPUDescriptorHandleForHeapStart:
                    d3d12_get_cpu_descriptor_handle_for_heap_start as PVOID,
                pfnGetGPUDescriptorHandleForHeapStart:
                    d3d12_get_gpu_descriptor_handle_for_heap_start as PVOID,
                pfnCreateShaderResourceView: d3d12_create_srv as PVOID,
                pfnCreateConstantBufferView: d3d12_create_cbv as PVOID,
                pfnCreateSampler: d3d12_create_sampler as PVOID,
                pfnCreateUnorderedAccessView: d3d12_create_uav as PVOID,
                pfnCreateRenderTargetView: d3d12_create_rtv as PVOID,
                pfnCreateDepthStencilView: d3d12_create_dsv as PVOID,
                pfnCalcPrivateRootSignatureSize: d3d12_calc_private_root_signature_size as PVOID,
                pfnCreateRootSignature: d3d12_create_root_signature as PVOID,
                pfnDestroyRootSignature: d3d12_destroy_root_signature as PVOID,
                pfnSerializeObject: d3d12_serialize_object as PVOID,
                pfnDestroyObjectSerialization: d3d12_destroy_object_serialization as PVOID,
                pfnCalcPrivateDeserializedObjectSize: d3d12_calc_private_deserialized_object_size
                    as PVOID,
                pfnCreateDeserializedObject: d3d12_create_deserialized_object as PVOID,
                pfnMapHeap: d3d12_map_heap as PVOID,
                pfnUnmapHeap: d3d12_unmap_heap as PVOID,
                pfnCalcPrivateHeapAndResourceSizes: d3d12_calc_private_heap_and_resource_sizes
                    as PVOID,
                pfnCreateHeapAndResource: d3d12_create_heap_and_resource as PVOID,
                pfnDestroyHeapAndResource: d3d12_destroy_heap_and_resource as PVOID,
                pfnMakeResident: d3d12_make_resident as PVOID,
                pfnEvict: d3d12_evict as PVOID,
                pfnCalcPrivateOpenedHeapAndResourceSizes:
                    d3d12_calc_private_opened_heap_and_resource_sizes as PVOID,
                pfnOpenHeapAndResource: d3d12_open_heap_and_resource as PVOID,
                pfnCopyDescriptors: d3d12_copy_descriptors as PVOID,
                pfnCopyDescriptorsSimple: d3d12_copy_descriptors_simple as PVOID,
                pfnCalcPrivateQueryHeapSize: d3d12_calc_private_query_heap_size as PVOID,
                pfnCreateQueryHeap: d3d12_create_query_heap as PVOID,
                pfnDestroyQueryHeap: d3d12_destroy_query_heap as PVOID,
                pfnCalcPrivateCommandSignatureSize: d3d12_calc_private_command_signature_size
                    as PVOID,
                pfnCreateCommandSignature: d3d12_create_command_signature as PVOID,
                pfnDestroyCommandSignature: d3d12_destroy_command_signature as PVOID,
                pfnCheckResourceVirtualAddress: d3d12_check_resource_virtual_address as PVOID,
                pfnCheckResourceAllocationInfo: d3d12_check_resource_allocation_info as PVOID,
                pfnCheckSubresourceInfo: d3d12_check_subresource_info as PVOID,
                pfnCheckExistingResourceAllocationInfo:
                    d3d12_check_existing_resource_allocation_info as PVOID,
                pfnOfferResources: d3d12_offer_resources as PVOID,
                pfnReclaimResources: d3d12_reclaim_resources as PVOID,
                pfnGetImplicitPhysicalAdapterMask: d3d12_get_implicit_physical_adapter_mask
                    as PVOID,
                pfnGetPresentPrivateDriverDataSize: d3d12_get_present_private_driver_data_size
                    as PVOID,
                pfnQueryNodeMap: d3d12_query_node_map as PVOID,
                pfnRetrieveShaderComment: d3d12_retrieve_shader_comment as PVOID,
                pfnCheckResourceAllocationHandle: d3d12_check_resource_allocation_handle as PVOID,
            };
            S_OK
        }
        D3D12DDI_TABLE_TYPE_COMMAND_LIST_3D => {
            if table_size < size_of::<D3D12DDI_COMMAND_LIST_FUNCS_3D_0003>() {
                return E_INVALIDARG;
            }
            if !h_adapter.pDrvPrivate.is_null() {
                let adapter = &*(h_adapter.pDrvPrivate as *const D3D12Adapter);
                adapter
                    .shared
                    .cmdlist_hrt_table
                    .store(h_rt_table.handle as usize, Ordering::Release);
            }
            let f = &mut *(p_table as *mut D3D12DDI_COMMAND_LIST_FUNCS_3D_0003);
            *f = D3D12DDI_COMMAND_LIST_FUNCS_3D_0003 {
                pfnCloseCommandList: d3d12_cl_close as PVOID,
                pfnResetCommandList: d3d12_cl_reset as PVOID,
                pfnDrawInstanced: d3d12_cl_draw_instanced as PVOID,
                pfnDrawIndexedInstanced: d3d12_cl_draw_indexed_instanced as PVOID,
                pfnDispatch: d3d12_cl_dispatch as PVOID,
                pfnClearUnorderedAccessViewUint: d3d12_cl_clear_uav_uint as PVOID,
                pfnClearUnorderedAccessViewFloat: d3d12_cl_clear_uav_float as PVOID,
                pfnClearRenderTargetView: d3d12_cl_clear_rtv as PVOID,
                pfnClearDepthStencilView: d3d12_cl_clear_dsv as PVOID,
                pfnDiscardResource: d3d12_cl_discard_resource as PVOID,
                pfnCopyTextureRegion: d3d12_cl_copy_texture_region as PVOID,
                pfnResourceCopy: d3d12_cl_resource_copy as PVOID,
                pfnCopyTiles: d3d12_cl_copy_tiles as PVOID,
                pfnCopyBufferRegion: d3d12_cl_copy_buffer_region as PVOID,
                pfnResourceResolveSubresource: d3d12_cl_resolve_subresource as PVOID,
                pfnExecuteBundle: d3d12_cl_execute_bundle as PVOID,
                pfnExecuteIndirect: d3d12_cl_execute_indirect as PVOID,
                pfnResourceBarrier: d3d12_cl_resource_barrier as PVOID,
                pfnBlt: d3d12_cl_blt as PVOID,
                pfnPresent: d3d12_cl_present as PVOID,
                pfnBeginQuery: d3d12_cl_begin_query as PVOID,
                pfnEndQuery: d3d12_cl_end_query as PVOID,
                pfnResolveQueryData: d3d12_cl_resolve_query_data as PVOID,
                pfnSetPredication: d3d12_cl_set_predication as PVOID,
                pfnIaSetTopology: d3d12_cl_ia_set_topology as PVOID,
                pfnRsSetViewports: d3d12_cl_rs_set_viewports as PVOID,
                pfnRsSetScissorRects: d3d12_cl_rs_set_scissor_rects as PVOID,
                pfnOmSetBlendFactor: d3d12_cl_om_set_blend_factor as PVOID,
                pfnOmSetStencilRef: d3d12_cl_om_set_stencil_ref as PVOID,
                pfnSetPipelineState: d3d12_cl_set_pipeline_state as PVOID,
                pfnSetDescriptorHeaps: d3d12_cl_set_descriptor_heaps as PVOID,
                pfnSetComputeRootSignature: d3d12_cl_set_compute_root_signature as PVOID,
                pfnSetGraphicsRootSignature: d3d12_cl_set_graphics_root_signature as PVOID,
                pfnSetComputeRootDescriptorTable: d3d12_cl_set_compute_root_descriptor_table
                    as PVOID,
                pfnSetGraphicsRootDescriptorTable: d3d12_cl_set_graphics_root_descriptor_table
                    as PVOID,
                pfnSetComputeRoot32BitConstant: d3d12_cl_set_compute_root_32bit_constant as PVOID,
                pfnSetGraphicsRoot32BitConstant: d3d12_cl_set_graphics_root_32bit_constant as PVOID,
                pfnSetComputeRoot32BitConstants: d3d12_cl_set_compute_root_32bit_constants as PVOID,
                pfnSetGraphicsRoot32BitConstants: d3d12_cl_set_graphics_root_32bit_constants
                    as PVOID,
                pfnSetComputeRootConstantBufferView: d3d12_cl_set_compute_root_cbv as PVOID,
                pfnSetGraphicsRootConstantBufferView: d3d12_cl_set_graphics_root_cbv as PVOID,
                pfnSetComputeRootShaderResourceView: d3d12_cl_set_compute_root_srv as PVOID,
                pfnSetGraphicsRootShaderResourceView: d3d12_cl_set_graphics_root_srv as PVOID,
                pfnSetComputeRootUnorderedAccessView: d3d12_cl_set_compute_root_uav as PVOID,
                pfnSetGraphicsRootUnorderedAccessView: d3d12_cl_set_graphics_root_uav as PVOID,
                pfnIASetIndexBuffer: d3d12_cl_ia_set_index_buffer as PVOID,
                pfnIASetVertexBuffers: d3d12_cl_ia_set_vertex_buffers as PVOID,
                pfnSOSetTargets: d3d12_cl_so_set_targets as PVOID,
                pfnOMSetRenderTargets: d3d12_cl_om_set_render_targets as PVOID,
                pfnSetMarker: d3d12_cl_set_marker as PVOID,
                pfnClearRootArguments: d3d12_cl_clear_root_arguments as PVOID,
            };
            S_OK
        }
        D3D12DDI_TABLE_TYPE_COMMAND_QUEUE_3D => {
            if table_size < size_of::<D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001>() {
                return E_INVALIDARG;
            }
            let f = &mut *(p_table as *mut D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001);
            *f = D3D12DDI_COMMAND_QUEUE_FUNCS_CORE_0001 {
                pfnExecuteCommandLists: d3d12_cq_execute_command_lists as PVOID,
                pfnUnused: core::ptr::null_mut(),
                pfnUnused2: core::ptr::null_mut(),
                pfnUpdateTileMappings: d3d12_cq_update_tile_mappings as PVOID,
                pfnCopyTileMappings: d3d12_cq_copy_tile_mappings as PVOID,
                pfnSignalFence: d3d12_cq_signal_fence as PVOID,
                pfnWaitForFence: d3d12_cq_wait_for_fence as PVOID,
            };
            S_OK
        }
        D3D12DDI_TABLE_TYPE_DXGI => {
            if table_size < size_of::<DXGI1_4_DDI_BASE_FUNCTIONS>() {
                return E_INVALIDARG;
            }
            core::ptr::write_bytes(p_table as *mut u8, 0, table_size);
            let f = &mut *(p_table as *mut DXGI1_4_DDI_BASE_FUNCTIONS);
            *f = DXGI1_4_DDI_BASE_FUNCTIONS {
                base1_3: DXGI1_3_DDI_BASE_FUNCTIONS {
                    base: DXGI1_1_DDI_BASE_FUNCTIONS {
                        pfnPresent: Some(d3d12_dxgi_present),
                        pfnGetGammaCaps: Some(d3d12_dxgi_ok),
                        pfnSetDisplayMode: Some(d3d12_dxgi_ok),
                        pfnSetResourcePriority: Some(d3d12_dxgi_ok),
                        pfnQueryResourceResidency: Some(d3d12_dxgi_query_residency),
                        pfnRotateResourceIdentities: Some(d3d12_dxgi_rotate_identities),
                        pfnBlt: Some(d3d12_dxgi_blt),
                        pfnResolveSharedResource: Some(d3d12_dxgi_resolve_shared),
                    },
                    pfnBlt1: Some(d3d12_dxgi_blt1),
                    pfnOfferResources: Some(d3d12_dxgi_offer),
                    pfnReclaimResources: Some(d3d12_dxgi_reclaim),
                    pfnGetMultiplaneOverlayCaps: None,
                    pfnGetMultiplaneOverlayGroupCaps: None,
                    pfnReserved1: None,
                    pfnPresentMultiplaneOverlay: None,
                    pfnReserved2: None,
                    pfnPresent1: Some(d3d12_dxgi_present1),
                    pfnCheckPresentDurationSupport: Some(d3d12_dxgi_check_present_duration),
                },
                pfnTrimResidencySet: Some(d3d12_dxgi_trim_residency),
                pfnCheckMultiplaneOverlayColorSpaceSupport: Some(d3d12_dxgi_check_mpo_colorspace),
                pfnPresentMultiplaneOverlay1: None,
            };
            S_OK
        }
        _ => DXGI_ERROR_UNSUPPORTED,
    }
}

pub(super) unsafe extern "system" fn d3d12_create_device(
    h_adapter: D3D12DDI_HADAPTER,
    args: *const D3D12DDIARG_CREATEDEVICE_0003,
) -> HRESULT {
    if args.is_null() || (*args).hDrvDevice.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let (h_rt_adapter, adapter_shared) = if !h_adapter.pDrvPrivate.is_null() {
        let ad = &*(h_adapter.pDrvPrivate as *const D3D12Adapter);
        (ad.h_rt_adapter.handle, Arc::clone(&ad.shared))
    } else {
        (
            core::ptr::null_mut(),
            Arc::new(D3D12AdapterShared {
                cmdlist_hrt_table: AtomicUsize::new(0),
            }),
        )
    };

    let transport: Box<dyn EscapeTransport> =
        if !a.pKTCallbacks.is_null() && (*a.pKTCallbacks).pfnEscapeCb.is_some() {
            Box::new(WddmCallbackTransport::new(
                h_rt_adapter,
                a.hRTDevice.handle,
                a.pKTCallbacks,
            ))
        } else if let Some((t, _)) = D3dkmtTransport::open_first_viogpu() {
            Box::new(t)
        } else {
            Box::new(WddmCallbackTransport::new(
                h_rt_adapter,
                a.hRTDevice.handle,
                core::ptr::null(),
            ))
        };

    let (gpu_state, host_max_samples) = D3D12GpuState::new(transport);
    let ctx_id = gpu_state.ctx_id;

    let (h_paging_queue, h_paging_sync_object) =
        kmt_mem::create_paging_queue(a.pKTCallbacks, a.hRTDevice.handle);
    let mut cmd_buf_alloc: D3DKMT_HANDLE = 0;
    let mut cmd_buf_gpu_va: u64 = 0;

    if h_paging_queue != 0 && !a.pKTCallbacks.is_null() {
        let kt = &*a.pKTCallbacks;
        if let Some(alloc_cb_fn) = kt.pfnAllocateCb {
            let mut cmd_priv = viogpu_abi::ViogpuAllocationPrivateData {
                magic: viogpu_abi::VIOGPU_ABI_MAGIC,
                version: viogpu_abi::VIOGPU_ABI_VERSION,
                flags: 0,
                target: PipeTextureTarget::Buffer as u32,
                pipe_format: PipeFormat::R8Unorm as u32,
                bind_flags: PipeBindFlags::CUSTOM,
                width: 4096,
                height: 1,
                depth: 1,
                array_size: 1,
                mip_levels: 1,
                sample_count: 0,
                pitch: 4096,
                is_primary: 0,
                is_3d: 0,
                is_blob: 0,
                blob_mem: 0,
                blob_flags: 0,
                blob_id: 0,
                byte_size: 4096,
                host_res_id: 0,
                ctx_id,
            };
            let mut alloc_info: D3DDDI_ALLOCATIONINFO2 = core::mem::zeroed();
            alloc_info.pPrivateDriverData =
                (&mut cmd_priv as *mut viogpu_abi::ViogpuAllocationPrivateData) as PVOID;
            alloc_info.PrivateDriverDataSize =
                size_of::<viogpu_abi::ViogpuAllocationPrivateData>() as UINT;
            let mut alloc_cb = D3DDDICB_ALLOCATE {
                pPrivateDriverData: core::ptr::null(),
                PrivateDriverDataSize: 0,
                hResource: core::ptr::null_mut(),
                hKMResource: 0,
                NumAllocations: 1,
                pAllocationInfo: (&mut alloc_info as *mut D3DDDI_ALLOCATIONINFO2)
                    as *mut D3DDDI_ALLOCATIONINFO,
            };
            if alloc_cb_fn(a.hRTDevice.handle, &mut alloc_cb) == S_OK && alloc_info.hAllocation != 0
            {
                cmd_buf_alloc = alloc_info.hAllocation;
                cmd_buf_gpu_va = kmt_mem::map_gpu_va_and_make_resident(
                    a.pKTCallbacks,
                    a.hRTDevice.handle,
                    h_paging_queue,
                    cmd_buf_alloc,
                    4096,
                );
            }
        }
    }

    let dev = Box::new(D3D12Device {
        h_rt_device: a.hRTDevice,
        kt_callbacks: a.pKTCallbacks,
        um_callbacks: a.p12UMCallbacks,
        adapter_shared,
        host_max_samples,
        h_paging_queue,
        _h_paging_sync_object: h_paging_sync_object,
        cmd_buf_alloc,
        cmd_buf_gpu_va,
        gpu: Mutex::new(gpu_state),
    });
    drv_slot::write_box(a.hDrvDevice.pDrvPrivate, dev);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_device(h_dev: D3D12DDI_HDEVICE) {
    drop(drv_slot::take_box::<D3D12Device>(h_dev.pDrvPrivate));
}

