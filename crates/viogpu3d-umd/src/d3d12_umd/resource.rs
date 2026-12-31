//! D3D12 Heap & Resource lifecycle, CPU map/unmap, GPU VA mapping, residency, and shared resource opening.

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
use super::cmdlist::*;
use super::dxgi::*;

// ---------------------------------------------------------------------------
// Heaps, Resources, Map/Unmap, Residency, Allocation Info
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_calc_private_heap_and_resource_sizes(
    _h_dev: D3D12DDI_HDEVICE,
    p_heap: *const D3D12DDIARG_CREATEHEAP_0001,
    p_res: *const D3D12DDIARG_CREATERESOURCE_0003,
) -> D3D12DDI_HEAP_AND_RESOURCE_SIZES {
    D3D12DDI_HEAP_AND_RESOURCE_SIZES {
        Heap: if p_heap.is_null() {
            0
        } else {
            size_of::<*mut D3D12Heap>()
        },
        Resource: if p_res.is_null() {
            0
        } else {
            size_of::<*mut D3D12Resource>()
        },
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_opened_heap_and_resource_sizes(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_OPENHEAP_0003,
) -> D3D12DDI_HEAP_AND_RESOURCE_SIZES {
    D3D12DDI_HEAP_AND_RESOURCE_SIZES {
        Heap: size_of::<*mut D3D12Heap>(),
        Resource: size_of::<*mut D3D12Resource>(),
    }
}

pub(super) unsafe extern "system" fn d3d12_map_heap(
    h_dev: D3D12DDI_HDEVICE,
    h_heap: D3D12DDI_HHEAP,
    pp_data: *mut PVOID,
) -> HRESULT {
    if pp_data.is_null() {
        return E_INVALIDARG;
    }
    let heap_ptr = read_drv_ptr::<D3D12Heap>(h_heap.pDrvPrivate);
    if heap_ptr.is_null() {
        *pp_data = core::ptr::null_mut();
        return E_INVALIDARG;
    }
    if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            gpu.flush_pending_readbacks();
        }
    }
    let heap = &mut *heap_ptr;
    if heap.cpu_backing.is_none() {
        let len = (heap.byte_size as usize).clamp(64, 256 * 1024 * 1024);
        heap.cpu_backing = Some(vec![0u8; len].into_boxed_slice());
    }
    *pp_data = heap
        .cpu_backing
        .as_mut()
        .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr() as PVOID);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_unmap_heap(_h_dev: D3D12DDI_HDEVICE, _h_heap: D3D12DDI_HHEAP) {}

pub(super) unsafe extern "system" fn d3d12_create_heap_and_resource(
    h_dev: D3D12DDI_HDEVICE,
    p_heap_desc: *const D3D12DDIARG_CREATEHEAP_0001,
    h_heap: D3D12DDI_HHEAP,
    h_rt_res: D3D12DDI_HRTRESOURCE,
    p_res_desc: *const D3D12DDIARG_CREATERESOURCE_0003,
    _p_clear_val: *const D3D12DDI_CLEAR_VALUES,
    h_res: D3D12DDI_HRESOURCE,
) -> HRESULT {
    let Some(dev) = get_dev(h_dev) else {
        return E_INVALIDARG;
    };

    let mut heap_ptr: *mut D3D12Heap = core::ptr::null_mut();
    let mut is_cpu_visible = false;
    let mut is_readback = false;
    let mut is_primary_heap = false;

    if !p_heap_desc.is_null() && !h_heap.pDrvPrivate.is_null() {
        let hd = &*p_heap_desc;
        is_cpu_visible = hd.CPUPageProperty != D3D12DDI_CPU_PAGE_PROPERTY_NOT_AVAILABLE;
        is_readback = hd.CPUPageProperty == D3D12DDI_CPU_PAGE_PROPERTY_WRITE_BACK;
        is_primary_heap = (hd.Flags & D3D12DDI_HEAP_FLAG_PRIMARY) != 0;
        let cpu_backing = if is_cpu_visible {
            let len = (hd.ByteSize as usize).clamp(64, 256 * 1024 * 1024);
            Some(vec![0u8; len].into_boxed_slice())
        } else {
            None
        };
        let boxed_heap = Box::new(D3D12Heap {
            byte_size: hd.ByteSize.max(65536),
            alignment: hd.Alignment.max(65536),
            memory_pool: hd.MemoryPool,
            cpu_page_property: hd.CPUPageProperty,
            flags: hd.Flags,
            cpu_backing,
            km_alloc_handle: 0,
            km_resource_handle: 0,
            gpu_va_base: 0,
            owns_kmt_alloc: false,
        });
        heap_ptr = Box::into_raw(boxed_heap);
        *(h_heap.pDrvPrivate as *mut *mut D3D12Heap) = heap_ptr;
    } else if !h_heap.pDrvPrivate.is_null() {
        heap_ptr = read_drv_ptr::<D3D12Heap>(h_heap.pDrvPrivate);
        if !heap_ptr.is_null() {
            let h = &*heap_ptr;
            is_cpu_visible = h.cpu_page_property != D3D12DDI_CPU_PAGE_PROPERTY_NOT_AVAILABLE;
            is_readback = h.cpu_page_property == D3D12DDI_CPU_PAGE_PROPERTY_WRITE_BACK;
            is_primary_heap = (h.flags & D3D12DDI_HEAP_FLAG_PRIMARY) != 0;
        }
    }

    if !p_res_desc.is_null() && !h_res.pDrvPrivate.is_null() {
        let rd = &*p_res_desc;
        let (total_bytes, row_pitch, slice_pitch) = compute_resource_total_bytes(rd);
        let width = (rd.Width.min(u32::MAX as u64) as u32).max(1);
        let height = if rd.ResourceType == D3D12DDI_RT_BUFFER {
            1
        } else {
            rd.Height.max(1)
        };
        let depth = if rd.ResourceType == D3D12DDI_RT_TEXTURE3D {
            (rd.DepthOrArraySize as u32).max(1)
        } else {
            1
        };
        let array_size = if rd.ResourceType == D3D12DDI_RT_TEXTURE3D
            || rd.ResourceType == D3D12DDI_RT_BUFFER
        {
            1
        } else {
            (rd.DepthOrArraySize as u32).max(1)
        };
        let mip_levels = if rd.ResourceType == D3D12DDI_RT_BUFFER {
            1
        } else {
            (rd.MipLevels as u32).max(1)
        };
        let nr_samples = if rd.ResourceType != D3D12DDI_RT_BUFFER && rd.SampleDesc.Count > 1 {
            rd.SampleDesc.Count
        } else {
            0
        };
        let target = map_d3d12_resource_target(rd.ResourceType, array_size);
        let pipe_fmt = if rd.ResourceType == D3D12DDI_RT_BUFFER {
            PipeFormat::R8Unorm
        } else {
            match DxgiFormat::from_u32(rd.Format).to_pipe_format() {
                PipeFormat::None => PipeFormat::B8G8R8A8Unorm,
                f => f,
            }
        };
        let is_depth = matches!(
            pipe_fmt,
            PipeFormat::Z16Unorm
                | PipeFormat::Z32Float
                | PipeFormat::S8UintZ24Unorm
                | PipeFormat::Z24UnormS8Uint
                | PipeFormat::Z32FloatS8X24Uint
        );
        let pipe_bind = if target == PipeTextureTarget::Buffer {
            PipeBindFlags::VERTEX_BUFFER
                | PipeBindFlags::INDEX_BUFFER
                | PipeBindFlags::CONSTANT_BUFFER
                | PipeBindFlags::SAMPLER_VIEW
                | PipeBindFlags::SHADER_BUFFER
        } else if is_depth || (rd.Flags & D3D12DDI_RESOURCE_FLAG_0003_DEPTH_STENCIL) != 0 {
            PipeBindFlags::DEPTH_STENCIL | PipeBindFlags::SAMPLER_VIEW
        } else {
            PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW
        };

        let mut host_res_id = 0u32;
        let mut ctx_id = 0u32;
        let mut gpu_va = 0u64;
        if let Ok(mut gpu) = dev.gpu.lock() {
            ctx_id = gpu.ctx_id;
            if ctx_id != 0 {
                let res_create = escape_create_resource_3d_ex(
                    gpu.transport.as_mut(),
                    ctx_id,
                    target as u32,
                    pipe_fmt as u32,
                    pipe_bind,
                    width,
                    height,
                    depth,
                    array_size,
                    mip_levels.saturating_sub(1),
                    nr_samples,
                );
                host_res_id = match res_create {
                    Ok(id) if id != 0 => id,
                    _ => {
                        let fallback_bind = if target == PipeTextureTarget::Buffer {
                            PipeBindFlags::VERTEX_BUFFER
                        } else if is_depth {
                            PipeBindFlags::DEPTH_STENCIL | PipeBindFlags::SAMPLER_VIEW
                        } else {
                            PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW
                        };
                        escape_create_resource_3d_ex(
                            gpu.transport.as_mut(),
                            ctx_id,
                            target as u32,
                            pipe_fmt as u32,
                            fallback_bind,
                            width,
                            height,
                            depth,
                            array_size,
                            mip_levels.saturating_sub(1),
                            0,
                        )
                        .unwrap_or(0)
                    }
                };
            }
            gpu_va = gpu.alloc_synthetic_gpu_va(total_bytes);
        }

        // Register KMD allocation for primaries, cross-adapter, or large resources so `dxgkrnl`,
        // DXGI SwapChain `Present`, and Task Manager VRAM counters track D3D12 allocations.
        let mut km_alloc_handle: D3DKMT_HANDLE = 0;
        let mut km_resource_handle: D3DKMT_HANDLE = 0;
        let mut kmd_owns_host_res = false;
        let is_cross_adapter = (rd.Flags & D3D12DDI_RESOURCE_FLAG_0003_CROSS_ADAPTER) != 0;
        let want_kmt_alloc = is_primary_heap || is_cross_adapter || total_bytes >= 4096;
        if want_kmt_alloc && !dev.kt_callbacks.is_null() && !dev.h_rt_device.handle.is_null() {
            if let Some(alloc_cb_fn) = (*dev.kt_callbacks).pfnAllocateCb {
                let alloc_flags = if !is_cpu_visible && !is_primary_heap && !is_cross_adapter {
                    viogpu_abi::alloc_flags::DEDICATED_VRAM
                } else {
                    0
                };
                let mut priv_data = viogpu_abi::ViogpuAllocationPrivateData {
                    magic: viogpu_abi::VIOGPU_ABI_MAGIC,
                    version: viogpu_abi::VIOGPU_ABI_VERSION,
                    flags: alloc_flags,
                    target: target as u32,
                    pipe_format: pipe_fmt as u32,
                    bind_flags: pipe_bind,
                    width,
                    height,
                    depth,
                    array_size,
                    mip_levels,
                    sample_count: nr_samples,
                    pitch: row_pitch,
                    is_primary: u32::from(is_primary_heap),
                    is_3d: 1,
                    is_blob: 0,
                    blob_mem: 0,
                    blob_flags: 0,
                    blob_id: 0,
                    byte_size: total_bytes,
                    host_res_id,
                    ctx_id,
                };
                let mut alloc_info: D3DDDI_ALLOCATIONINFO2 = core::mem::zeroed();
                alloc_info.pPrivateDriverData =
                    (&mut priv_data as *mut viogpu_abi::ViogpuAllocationPrivateData) as PVOID;
                alloc_info.PrivateDriverDataSize =
                    size_of::<viogpu_abi::ViogpuAllocationPrivateData>() as UINT;
                let mut alloc_cb = D3DDDICB_ALLOCATE {
                    pPrivateDriverData: core::ptr::null(),
                    PrivateDriverDataSize: 0,
                    hResource: h_rt_res.handle,
                    hKMResource: 0,
                    NumAllocations: 1,
                    pAllocationInfo: (&mut alloc_info as *mut D3DDDI_ALLOCATIONINFO2)
                        as *mut D3DDDI_ALLOCATIONINFO,
                };
                if alloc_cb_fn(dev.h_rt_device.handle, &mut alloc_cb) == S_OK
                    && alloc_info.hAllocation != 0
                {
                    km_alloc_handle = alloc_info.hAllocation;
                    km_resource_handle = alloc_cb.hKMResource;
                    kmd_owns_host_res = true;
                    if host_res_id == 0 && priv_data.host_res_id != 0 {
                        host_res_id = priv_data.host_res_id;
                        if let Ok(mut gpu) = dev.gpu.lock() {
                            let ctx_id = gpu.ctx_id;
                            if ctx_id != 0 {
                                let _ = escape_attach_resource(
                                    gpu.transport.as_mut(),
                                    ctx_id,
                                    host_res_id,
                                );
                            }
                        }
                    }
                    if dev.h_paging_queue != 0 {
                        let mapped_va = kmt_mem::map_gpu_va_and_make_resident(
                            dev.kt_callbacks,
                            dev.h_rt_device.handle,
                            dev.h_paging_queue,
                            km_alloc_handle,
                            total_bytes,
                        );
                        if mapped_va != 0 {
                            gpu_va = mapped_va;
                        }
                    }
                }
            }
        }

        if !heap_ptr.is_null() && (*heap_ptr).km_alloc_handle == 0 && km_alloc_handle != 0 {
            (*heap_ptr).km_alloc_handle = km_alloc_handle;
            (*heap_ptr).km_resource_handle = km_resource_handle;
            (*heap_ptr).gpu_va_base = gpu_va;
        }

        let placement_off = rd.ReuseBufferGPUVA.UMD.Offset;
        let (cpu_ptr, owned_cpu_backing) = if is_cpu_visible {
            if !heap_ptr.is_null() {
                let h = &mut *heap_ptr;
                if h.cpu_backing.is_none() {
                    let len = (h.byte_size as usize).clamp(64, 256 * 1024 * 1024);
                    h.cpu_backing = Some(vec![0u8; len].into_boxed_slice());
                }
                if let Some(buf) = &mut h.cpu_backing {
                    let off = (placement_off as usize).min(buf.len().saturating_sub(1));
                    (buf.as_mut_ptr().add(off), None)
                } else {
                    (core::ptr::null_mut(), None)
                }
            } else {
                let mut b = vec![0u8; (total_bytes as usize).clamp(64, 256 * 1024 * 1024)]
                    .into_boxed_slice();
                let p = b.as_mut_ptr();
                (p, Some(b))
            }
        } else {
            (core::ptr::null_mut(), None)
        };

        let res_box = Box::new(D3D12Resource {
            host_res_id,
            kmd_owns_host_res,
            km_alloc_handle,
            km_resource_handle,
            gpu_va,
            byte_size: total_bytes,
            resource_type: rd.ResourceType,
            target,
            raw_dxgi_format: rd.Format,
            pipe_format: pipe_fmt,
            width,
            height,
            depth,
            array_size,
            mip_levels,
            nr_samples,
            layout: rd.Layout,
            row_pitch,
            slice_pitch,
            is_cpu_visible,
            is_readback,
            is_primary: is_primary_heap,
            cpu_ptr,
            owned_cpu_backing,
        });
        let res_raw = Box::into_raw(res_box);
        *(h_res.pDrvPrivate as *mut *mut D3D12Resource) = res_raw;
        if let Ok(mut gpu) = dev.gpu.lock() {
            gpu.register_gpu_va(gpu_va, total_bytes.max(65536), res_raw);
        }
    }

    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_heap_and_resource(
    h_dev: D3D12DDI_HDEVICE,
    h_heap: D3D12DDI_HHEAP,
    h_res: D3D12DDI_HRESOURCE,
) {
    let dev_opt = get_dev(h_dev);
    if !h_res.pDrvPrivate.is_null() {
        let slot = h_res.pDrvPrivate as *mut *mut D3D12Resource;
        let ptr = *slot;
        if !ptr.is_null() {
            *slot = core::ptr::null_mut();
            let res = Box::from_raw(ptr);
            if let Some(dev) = dev_opt {
                if let Ok(mut gpu) = dev.gpu.lock() {
                    gpu.purge_pending_readbacks(ptr);
                    gpu.unregister_gpu_va(ptr);
                    let ctx_id = gpu.ctx_id;
                    if res.host_res_id != 0 && ctx_id != 0 {
                        let _ = gpu.flush_virgl();
                        if res.kmd_owns_host_res {
                            let _ = escape_detach_resource(
                                gpu.transport.as_mut(),
                                ctx_id,
                                res.host_res_id,
                            );
                        } else {
                            let _ = escape_destroy_resource(
                                gpu.transport.as_mut(),
                                ctx_id,
                                res.host_res_id,
                            );
                        }
                    }
                }
                if res.km_alloc_handle != 0 && !dev.kt_callbacks.is_null() {
                    let kt = &*dev.kt_callbacks;
                    if let Some(dealloc2) = kt.pfnDeallocate2Cb {
                        let h = res.km_alloc_handle;
                        let req = D3DDDICB_DEALLOCATE2 {
                            hResource: core::ptr::null_mut(),
                            NumAllocations: 1,
                            HandleList: &h,
                            Flags: 0,
                        };
                        let _ = dealloc2(dev.h_rt_device.handle, &req);
                    }
                }
            }
        }
    }
    if !h_heap.pDrvPrivate.is_null() {
        let slot = h_heap.pDrvPrivate as *mut *mut D3D12Heap;
        if !(*slot).is_null() {
            drop(Box::from_raw(*slot));
            *slot = core::ptr::null_mut();
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_open_heap_and_resource(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_OPENHEAP_0003,
    h_heap: D3D12DDI_HHEAP,
    _h_rt_res: D3D12DDI_HRTRESOURCE,
    h_res: D3D12DDI_HRESOURCE,
) -> HRESULT {
    let Some(dev) = get_dev(h_dev) else {
        return E_INVALIDARG;
    };
    if args.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let mut km_alloc_handle: D3DKMT_HANDLE = 0;
    let mut host_res_id = 0u32;
    let mut width = 1u32;
    let mut height = 1u32;
    let mut depth = 1u32;
    let mut array_size = 1u32;
    let mut mip_levels = 1u32;
    let mut nr_samples = 0u32;
    let mut pipe_format = PipeFormat::B8G8R8A8Unorm;
    let mut row_pitch = 256u32;
    let mut byte_size = 4096u64;
    let mut is_primary = false;

    if a.NumAllocations > 0 && !a.pOpenAllocationInfo.is_null() {
        let info = &*a.pOpenAllocationInfo;
        km_alloc_handle = info.hAllocation;
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize)
                >= size_of::<viogpu_abi::ViogpuAllocationPrivateData>()
        {
            let pd = core::ptr::read_unaligned(
                info.pPrivateDriverData as *const viogpu_abi::ViogpuAllocationPrivateData,
            );
            if pd.magic == viogpu_abi::VIOGPU_ABI_MAGIC {
                host_res_id = pd.host_res_id;
                width = pd.width.max(1);
                height = pd.height.max(1);
                depth = pd.depth.max(1);
                array_size = pd.array_size.max(1);
                mip_levels = pd.mip_levels.max(1);
                nr_samples = pd.sample_count;
                pipe_format = PipeFormat::from_u32(pd.pipe_format).unwrap_or(PipeFormat::B8G8R8A8Unorm);
                row_pitch = pd.pitch.max(4);
                byte_size = pd.byte_size.max(4096);
                is_primary = pd.is_primary != 0;
            }
        }
    }

    let mut gpu_va = if km_alloc_handle != 0 && dev.h_paging_queue != 0 {
        kmt_mem::map_gpu_va_and_make_resident(
            dev.kt_callbacks,
            dev.h_rt_device.handle,
            dev.h_paging_queue,
            km_alloc_handle,
            byte_size,
        )
    } else {
        0
    };
    if let Ok(mut gpu) = dev.gpu.lock() {
        let ctx_id = gpu.ctx_id;
        if host_res_id != 0 && ctx_id != 0 {
            let _ = escape_attach_resource(gpu.transport.as_mut(), ctx_id, host_res_id);
        }
        if gpu_va == 0 {
            gpu_va = gpu.alloc_synthetic_gpu_va(byte_size);
        }
    }

    if !h_heap.pDrvPrivate.is_null() {
        let heap = Box::new(D3D12Heap {
            byte_size,
            alignment: 65536,
            memory_pool: D3D12DDI_MEMORY_POOL_L1,
            cpu_page_property: D3D12DDI_CPU_PAGE_PROPERTY_NOT_AVAILABLE,
            flags: if is_primary { D3D12DDI_HEAP_FLAG_PRIMARY } else { 0 },
            cpu_backing: None,
            km_alloc_handle,
            km_resource_handle: a.hKMResource,
            gpu_va_base: gpu_va,
            owns_kmt_alloc: false,
        });
        *(h_heap.pDrvPrivate as *mut *mut D3D12Heap) = Box::into_raw(heap);
    }
    if !h_res.pDrvPrivate.is_null() {
        let res = Box::into_raw(Box::new(D3D12Resource {
            host_res_id,
            kmd_owns_host_res: true,
            km_alloc_handle,
            km_resource_handle: a.hKMResource,
            gpu_va,
            byte_size,
            resource_type: D3D12DDI_RT_TEXTURE2D,
            target: PipeTextureTarget::Texture2d,
            raw_dxgi_format: DxgiFormat::B8G8R8A8Unorm as u32,
            pipe_format,
            width,
            height,
            depth,
            array_size,
            mip_levels,
            nr_samples,
            layout: D3D12DDI_TL_UNDEFINED,
            row_pitch,
            slice_pitch: row_pitch.saturating_mul(height),
            is_cpu_visible: false,
            is_readback: false,
            is_primary,
            cpu_ptr: core::ptr::null_mut(),
            owned_cpu_backing: None,
        }));
        *(h_res.pDrvPrivate as *mut *mut D3D12Resource) = res;
        if let Ok(mut gpu) = dev.gpu.lock() {
            gpu.register_gpu_va(gpu_va, byte_size.max(65536), res);
        }
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_make_resident(
    _h_dev: D3D12DDI_HDEVICE,
    args: *mut D3D12DDIARG_MAKERESIDENT_0001,
) -> HRESULT {
    if !args.is_null() {
        (*args).WaitMask = 0;
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_evict(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_EVICT,
) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_offer_resources(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_OFFERRESOURCES,
) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_reclaim_resources(
    _h_dev: D3D12DDI_HDEVICE,
    args: *mut D3D12DDIARG_RECLAIMRESOURCES_0001,
) -> HRESULT {
    if !args.is_null() {
        let a = &mut *args;
        a.WaitMask = 0;
        if !a.pDiscarded.is_null() {
            for i in 0..(a.NumObjects as usize) {
                *a.pDiscarded.add(i) = 0;
            }
        }
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_check_resource_virtual_address(
    _h_dev: D3D12DDI_HDEVICE,
    h_res: D3D12DDI_HRESOURCE,
) -> D3D12DDI_GPU_VIRTUAL_ADDRESS {
    let res = read_drv_ptr::<D3D12Resource>(h_res.pDrvPrivate);
    if res.is_null() {
        0
    } else {
        (*res).gpu_va
    }
}

pub(super) unsafe extern "system" fn d3d12_check_resource_allocation_info(
    _h_dev: D3D12DDI_HDEVICE,
    desc: *const D3D12DDIARG_CREATERESOURCE_0003,
    _opt_flags: UINT,
    alignment_restriction: u64,
    _visible_node_mask: UINT,
    p_info: *mut D3D12DDI_RESOURCE_ALLOCATION_INFO,
) {
    if desc.is_null() || p_info.is_null() {
        return;
    }
    let d = &*desc;
    let (raw_bytes, _, _) = compute_resource_total_bytes(d);
    let default_align = if d.ResourceType != D3D12DDI_RT_BUFFER && d.SampleDesc.Count > 1 {
        4 * 1024 * 1024u64
    } else {
        65536u64
    };
    let align = if alignment_restriction > 0 {
        alignment_restriction.max(default_align)
    } else {
        default_align
    };
    let layout = if d.ResourceType == D3D12DDI_RT_BUFFER {
        D3D12DDI_TL_ROW_MAJOR
    } else {
        d.Layout
    };
    *p_info = D3D12DDI_RESOURCE_ALLOCATION_INFO {
        ResourceDataSize: align_up_u64(raw_bytes, align),
        AdditionalDataHeaderSize: 0,
        AdditionalDataSize: 0,
        ResourceDataAlignment: align,
        AdditionalDataHeaderAlignment: 0,
        AdditionalDataAlignment: 0,
        Layout: layout,
        MipLevelSwizzleTransition: 0,
    };
}

pub(super) unsafe extern "system" fn d3d12_check_subresource_info(
    _h_dev: D3D12DDI_HDEVICE,
    h_res: D3D12DDI_HRESOURCE,
    subresource: UINT,
    p_info: *mut D3D12DDI_SUBRESOURCE_INFO,
) {
    if p_info.is_null() {
        return;
    }
    let res = read_drv_ptr::<D3D12Resource>(h_res.pDrvPrivate);
    if res.is_null() {
        *p_info = D3D12DDI_SUBRESOURCE_INFO::default();
        return;
    }
    let r = &*res;
    let (mip, slice) = decompose_subresource(subresource, r.mip_levels);
    let w = (r.width >> mip).max(1);
    let h = (r.height >> mip).max(1);
    let layout = dxgi_format_surface_layout(r.raw_dxgi_format, w, h);
    let rp = align_up_u32(layout.row_pitch, 256) as u64;
    let sp = rp.saturating_mul(layout.num_rows.max(1) as u64);
    *p_info = D3D12DDI_SUBRESOURCE_INFO {
        Offset: (slice as u64).saturating_mul(r.slice_pitch as u64),
        RowStride: rp,
        DepthStride: sp,
        RowBytePreSwizzleOffset: 0,
        ColumnPreSwizzleOffset: 0,
        DepthPreSwizzleOffset: 0,
    };
}

pub(super) unsafe extern "system" fn d3d12_check_existing_resource_allocation_info(
    _h_dev: D3D12DDI_HDEVICE,
    h_res: D3D12DDI_HRESOURCE,
    p_info: *mut D3D12DDI_RESOURCE_ALLOCATION_INFO,
    p_alloc: *mut D3DKMT_HANDLE,
) {
    let res = read_drv_ptr::<D3D12Resource>(h_res.pDrvPrivate);
    if !p_info.is_null() {
        if res.is_null() {
            *p_info = D3D12DDI_RESOURCE_ALLOCATION_INFO::default();
        } else {
            let r = &*res;
            let align = if r.nr_samples > 1 {
                4 * 1024 * 1024u64
            } else {
                65536u64
            };
            *p_info = D3D12DDI_RESOURCE_ALLOCATION_INFO {
                ResourceDataSize: align_up_u64(r.byte_size, align),
                AdditionalDataHeaderSize: 0,
                AdditionalDataSize: 0,
                ResourceDataAlignment: align,
                AdditionalDataHeaderAlignment: 0,
                AdditionalDataAlignment: 0,
                Layout: r.layout,
                MipLevelSwizzleTransition: 0,
            };
        }
    }
    if !p_alloc.is_null() {
        *p_alloc = if res.is_null() {
            0
        } else {
            (*res).km_alloc_handle
        };
    }
}

pub(super) unsafe extern "system" fn d3d12_check_resource_allocation_handle(
    _h_dev: D3D12DDI_HDEVICE,
    h_res: D3D12DDI_HRESOURCE,
) -> D3DKMT_HANDLE {
    let res = read_drv_ptr::<D3D12Resource>(h_res.pDrvPrivate);
    if res.is_null() {
        0
    } else {
        (*res).km_alloc_handle
    }
}

