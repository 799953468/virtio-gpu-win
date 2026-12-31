//! D3D12 DXGI 1.4 base DDI table callbacks.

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

// ---------------------------------------------------------------------------
// DXGI Base Table (`D3D12DDI_TABLE_TYPE_DXGI` / `DXGI1_4_DDI_BASE_FUNCTIONS`)
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_dxgi_ok(_arg: PVOID) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_present(_args: *mut DXGI_DDI_ARG_PRESENT) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_present1(_args: *mut DXGI_DDI_ARG_PRESENT1) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_blt(_args: *mut DXGI_DDI_ARG_BLT) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_blt1(_args: *mut DXGI_DDI_ARG_BLT1) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_query_residency(
    args: *mut DXGI_DDI_ARG_QUERYRESOURCERESIDENCY,
) -> HRESULT {
    if !args.is_null() {
        let a = &*args;
        if !a.pStatus.is_null() {
            for i in 0..(a.Resources as usize) {
                *a.pStatus.add(i) = 1; // DXGI_DDI_RESIDENCY_FULLY_RESIDENT
            }
        }
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_rotate_identities(
    _args: *mut DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES,
) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_resolve_shared(
    _args: *mut DXGI_DDI_ARG_RESOLVESHAREDRESOURCE,
) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_offer(_args: *mut DXGI_DDI_ARG_OFFERRESOURCES) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_reclaim(args: *mut DXGI_DDI_ARG_RECLAIMRESOURCES) -> HRESULT {
    if !args.is_null() {
        let a = &*args;
        if !a.pDiscarded.is_null() {
            for i in 0..(a.Resources as usize) {
                *a.pDiscarded.add(i) = 0;
            }
        }
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_check_present_duration(
    _args: *mut DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT,
) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

pub(super) unsafe extern "system" fn d3d12_dxgi_trim_residency(
    _args: *mut DXGI_DDI_ARG_TRIMRESIDENCYSET,
) -> HRESULT {
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_dxgi_check_mpo_colorspace(
    args: *mut DXGI_DDI_ARG_CHECKMULTIPLANEOVERLAYCOLORSPACESUPPORT,
) -> HRESULT {
    if !args.is_null() {
        (*args).Supported = 0;
    }
    S_OK
}

