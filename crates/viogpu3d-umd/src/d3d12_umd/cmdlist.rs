//! D3D12 Command List recording, VirGL replay, ExecuteIndirect, Query resolution, and Command Queue execution.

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
use super::dxgi::*;

// ---------------------------------------------------------------------------
// Command List 3D Functions (`D3D12DDI_COMMAND_LIST_FUNCS_3D_0003`)
// ---------------------------------------------------------------------------

#[inline]
pub(super) unsafe fn get_cl<'a>(h_cl: D3D12DDI_HCOMMANDLIST) -> Option<&'a mut D3D12CommandList> {
    drv_slot::get_mut(h_cl.pDrvPrivate)
}

pub(super) unsafe extern "system" fn d3d12_cl_close(h_cl: D3D12DDI_HCOMMANDLIST) {
    if let Some(cl) = get_cl(h_cl) {
        cl.closed = true;
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_reset(
    h_cl: D3D12DDI_HCOMMANDLIST,
    _args: *const D3D12DDIARG_RESETCOMMANDLIST,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.clear();
        cl.closed = false;
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_draw_instanced(
    h_cl: D3D12DDI_HCOMMANDLIST,
    vertex_count: UINT,
    instance_count: UINT,
    start_vertex: UINT,
    start_instance: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::DrawInstanced {
            vertex_count,
            instance_count,
            start_vertex,
            start_instance,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_draw_indexed_instanced(
    h_cl: D3D12DDI_HCOMMANDLIST,
    index_count: UINT,
    instance_count: UINT,
    start_index: UINT,
    base_vertex: i32,
    start_instance: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::DrawIndexedInstanced {
            index_count,
            instance_count,
            start_index,
            base_vertex,
            start_instance,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_dispatch(
    h_cl: D3D12DDI_HCOMMANDLIST,
    x: UINT,
    y: UINT,
    z: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::Dispatch { x, y, z });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_clear_uav_uint(
    h_cl: D3D12DDI_HCOMMANDLIST,
    _gpu_handle: D3D12DDI_GPU_DESCRIPTOR_HANDLE,
    cpu_handle: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    h_res: D3D12DDI_HRESOURCE,
    values: *const [UINT; 4],
    _num_rects: UINT,
    _rects: *const RECT,
) {
    if let Some(cl) = get_cl(h_cl) {
        let desc = if cpu_handle.ptr != 0 {
            *(cpu_handle.ptr as *const D3D12Descriptor)
        } else {
            D3D12Descriptor::default()
        };
        let vals = if values.is_null() { [0; 4] } else { *values };
        cl.cmds.push(RecordedCmd::ClearUavUint {
            desc,
            res_ptr: read_drv_ptr(h_res.pDrvPrivate),
            values: vals,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_clear_uav_float(
    h_cl: D3D12DDI_HCOMMANDLIST,
    _gpu_handle: D3D12DDI_GPU_DESCRIPTOR_HANDLE,
    cpu_handle: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    h_res: D3D12DDI_HRESOURCE,
    values: *const [f32; 4],
    _num_rects: UINT,
    _rects: *const RECT,
) {
    if let Some(cl) = get_cl(h_cl) {
        let desc = if cpu_handle.ptr != 0 {
            *(cpu_handle.ptr as *const D3D12Descriptor)
        } else {
            D3D12Descriptor::default()
        };
        let vals = if values.is_null() { [0.0; 4] } else { *values };
        cl.cmds.push(RecordedCmd::ClearUavFloat {
            desc,
            res_ptr: read_drv_ptr(h_res.pDrvPrivate),
            values: vals,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_clear_rtv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    cpu_handle: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    rgba: *const [f32; 4],
    num_rects: UINT,
    rects: *const RECT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if cpu_handle.ptr == 0 {
            return;
        }
        let desc = *(cpu_handle.ptr as *const D3D12Descriptor);
        let color = if rgba.is_null() {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            *rgba
        };
        let rect_vec = if !rects.is_null() && num_rects > 0 {
            core::slice::from_raw_parts(rects, num_rects as usize).to_vec()
        } else {
            Vec::new()
        };
        cl.cmds.push(RecordedCmd::ClearRenderTargetView {
            desc,
            rgba: color,
            rects: rect_vec,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_clear_dsv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    cpu_handle: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    clear_flags: UINT,
    depth: f32,
    stencil: u8,
    num_rects: UINT,
    rects: *const RECT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if cpu_handle.ptr == 0 {
            return;
        }
        let desc = *(cpu_handle.ptr as *const D3D12Descriptor);
        let rect_vec = if !rects.is_null() && num_rects > 0 {
            core::slice::from_raw_parts(rects, num_rects as usize).to_vec()
        } else {
            Vec::new()
        };
        cl.cmds.push(RecordedCmd::ClearDepthStencilView {
            desc,
            flags: clear_flags,
            depth,
            stencil,
            rects: rect_vec,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_discard_resource(
    _h_cl: D3D12DDI_HCOMMANDLIST,
    _h_res: D3D12DDI_HRESOURCE,
    _args: *const D3D12DDIARG_DISCARD_RESOURCE_0003,
) {
}

pub(super) unsafe fn decode_placed_layout(
    placed: D3D12DDIARG_PLACED_RESOURCE,
    offset: u64,
) -> (bool, u32, Option<D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT>) {
    match placed.Layout {
        D3D12DDI_RL_SELECT_SUBRESOURCE => (true, offset as u32, None),
        D3D12DDI_RL_PLACED_PHYSICAL_SUBRESOURCE_PITCHED if !placed.pLayout.is_null() => {
            let p = *(placed.pLayout as *const D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT);
            (false, 0, Some(p))
        }
        D3D12DDI_RL_PLACED_VIRTUAL_SUBRESOURCE_PITCHED if !placed.pLayout.is_null() => {
            let v = *(placed.pLayout as *const D3D12DDIARG_VIRTUAL_SUBRESOURCE_PITCHED_LAYOUT);
            (
                false,
                0,
                Some(D3D12DDIARG_PHYSICAL_SUBRESOURCE_PITCHED_LAYOUT {
                    Format: v.Format,
                    PhysicalWidth: v.VirtualWidth,
                    PhysicalHeight: v.VirtualHeight,
                    PhysicalDepth: v.VirtualDepth,
                    Pitch: v.Pitch,
                    SlicePitch: v.SlicePitch,
                }),
            )
        }
        _ => (true, offset as u32, None),
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_copy_texture_region(
    h_cl: D3D12DDI_HCOMMANDLIST,
    p_dst: *const D3D12DDIARG_BUFFER_PLACEMENT,
    dst_layout: D3D12DDIARG_PLACED_RESOURCE,
    dst_x: UINT,
    dst_y: UINT,
    dst_z: UINT,
    p_src: *const D3D12DDIARG_BUFFER_PLACEMENT,
    src_layout: D3D12DDIARG_PLACED_RESOURCE,
    p_src_box: *const D3D12DDI_BOX,
) {
    if let Some(cl) = get_cl(h_cl) {
        if p_dst.is_null() || p_src.is_null() {
            return;
        }
        let d = &*p_dst;
        let s = &*p_src;
        let (dst_is_subres, dst_subres, dst_pitched) =
            decode_placed_layout(dst_layout, d.UMD.Offset);
        let (src_is_subres, src_subres, src_pitched) =
            decode_placed_layout(src_layout, s.UMD.Offset);
        cl.cmds.push(RecordedCmd::CopyTextureRegion {
            dst_res: read_drv_ptr(d.UMD.hResource.pDrvPrivate),
            dst_offset: d.UMD.Offset,
            dst_is_subres,
            dst_subres,
            dst_pitched,
            dst_xyz: [dst_x, dst_y, dst_z],
            src_res: read_drv_ptr(s.UMD.hResource.pDrvPrivate),
            src_offset: s.UMD.Offset,
            src_is_subres,
            src_subres,
            src_pitched,
            src_box: if p_src_box.is_null() {
                None
            } else {
                Some(*p_src_box)
            },
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_resource_copy(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_dst: D3D12DDI_HRESOURCE,
    h_src: D3D12DDI_HRESOURCE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::ResourceCopy {
            dst_res: read_drv_ptr(h_dst.pDrvPrivate),
            src_res: read_drv_ptr(h_src.pDrvPrivate),
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_copy_tiles(
    _h_cl: D3D12DDI_HCOMMANDLIST,
    _h_res: D3D12DDI_HRESOURCE,
    _coord: PVOID,
    _size: PVOID,
    _h_buf: D3D12DDI_HRESOURCE,
    _buf_off: u64,
    _flags: UINT,
) {
}

pub(super) unsafe extern "system" fn d3d12_cl_copy_buffer_region(
    h_cl: D3D12DDI_HCOMMANDLIST,
    dst: D3D12DDIARG_BUFFER_PLACEMENT,
    src: D3D12DDIARG_BUFFER_PLACEMENT,
    src_bytes: u64,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::CopyBufferRegion {
            dst_res: read_drv_ptr(dst.UMD.hResource.pDrvPrivate),
            dst_offset: dst.UMD.Offset,
            src_res: read_drv_ptr(src.UMD.hResource.pDrvPrivate),
            src_offset: src.UMD.Offset,
            num_bytes: src_bytes,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_resolve_subresource(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_dst: D3D12DDI_HRESOURCE,
    dst_subres: UINT,
    h_src: D3D12DDI_HRESOURCE,
    src_subres: UINT,
    format: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::ResolveSubresource {
            dst_res: read_drv_ptr(h_dst.pDrvPrivate),
            dst_subres,
            src_res: read_drv_ptr(h_src.pDrvPrivate),
            src_subres,
            format,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_execute_bundle(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_bundle: D3D12DDI_HCOMMANDLIST,
) {
    if let Some(cl) = get_cl(h_cl) {
        let b = read_drv_ptr::<D3D12CommandList>(h_bundle.pDrvPrivate);
        if !b.is_null() {
            cl.cmds.push(RecordedCmd::ExecuteBundle(b));
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_execute_indirect(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_sig: D3D12DDI_HCOMMANDSIGNATURE,
    max_count: UINT,
    arg_buf: D3D12DDIARG_BUFFER_PLACEMENT,
    cnt_buf: D3D12DDIARG_BUFFER_PLACEMENT,
) {
    if let Some(cl) = get_cl(h_cl) {
        let sig = read_drv_ptr::<D3D12CommandSignature>(h_sig.pDrvPrivate);
        let arg_res = read_drv_ptr::<D3D12Resource>(arg_buf.UMD.hResource.pDrvPrivate);
        let cnt_res = read_drv_ptr::<D3D12Resource>(cnt_buf.UMD.hResource.pDrvPrivate);
        if !sig.is_null() && !arg_res.is_null() && max_count > 0 {
            cl.cmds.push(RecordedCmd::ExecuteIndirect {
                sig,
                max_count,
                arg_res,
                arg_offset: arg_buf.UMD.Offset,
                cnt_res,
                cnt_offset: cnt_buf.UMD.Offset,
            });
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_resource_barrier(
    h_cl: D3D12DDI_HCOMMANDLIST,
    count: UINT,
    barriers: *const D3D12DDIARG_RESOURCE_BARRIER_0003,
) {
    if let Some(cl) = get_cl(h_cl) {
        let mut has_uav = false;
        if !barriers.is_null() && count > 0 {
            for i in 0..(count as usize) {
                let b = &*barriers.add(i);
                if b.Type == D3D12DDI_RESOURCE_BARRIER_TYPE_UAV
                    || b.Type == D3D12DDI_RESOURCE_BARRIER_TYPE_ALIASING
                {
                    has_uav = true;
                }
            }
        }
        if has_uav {
            cl.cmds.push(RecordedCmd::ResourceBarrier { has_uav: true });
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_blt(
    h_cl: D3D12DDI_HCOMMANDLIST,
    args: *const D3D12DDIARG_BLT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if !args.is_null() {
            let a = &*args;
            cl.cmds.push(RecordedCmd::CopyTextureRegion {
                dst_res: read_drv_ptr(a.hDstResource.pDrvPrivate),
                dst_offset: a.DstSubresource as u64,
                dst_is_subres: true,
                dst_subres: a.DstSubresource,
                dst_pitched: None,
                dst_xyz: [a.DstLeft, a.DstTop, 0],
                src_res: read_drv_ptr(a.hSrcResource.pDrvPrivate),
                src_offset: a.SrcSubresource as u64,
                src_is_subres: true,
                src_subres: a.SrcSubresource,
                src_pitched: None,
                src_box: Some(D3D12DDI_BOX {
                    Left: a.SrcLeft as i32,
                    Top: a.SrcTop as i32,
                    Front: 0,
                    Right: a.SrcRight as i32,
                    Bottom: a.SrcBottom as i32,
                    Back: 1,
                }),
            });
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_present(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_queue: D3D12DDI_HCOMMANDQUEUE,
    args: *const D3D12DDIARG_PRESENT_0001,
    out_present: *mut D3D12DDI_PRESENT_0003,
) {
    if args.is_null() || out_present.is_null() {
        return;
    }
    core::ptr::write_bytes(out_present as *mut u8, 0, size_of::<D3D12DDI_PRESENT_0003>());
    let a = &*args;
    let out = &mut *out_present;
    let q_ptr = read_drv_ptr::<D3D12CommandQueue>(h_queue.pDrvPrivate);
    if !q_ptr.is_null() {
        out.hContext = (*q_ptr).h_kmt_context;
    }
    let mut src_res_ptr: *mut D3D12Resource = core::ptr::null_mut();
    if a.SurfacesToPresent > 0 && !a.phSurfacesToPresent.is_null() {
        src_res_ptr = read_drv_ptr((*a.phSurfacesToPresent).hSurface.pDrvPrivate);
        if !src_res_ptr.is_null() {
            out.hSrcAllocation = (*src_res_ptr).km_alloc_handle;
        }
    }
    let dst_res_ptr = read_drv_ptr::<D3D12Resource>(a.hDstResource.pDrvPrivate);
    if !dst_res_ptr.is_null() {
        out.hDstAllocation = (*dst_res_ptr).km_alloc_handle;
    }
    out.AddedGpuWork = 0;
    out.BackBufferMultiplicity = 1;

    // Flush any queued 3D work on the device and trigger scanout flush if presenting a primary.
    if let Some(cl) = get_cl(h_cl) {
        if !cl.dev.is_null() {
            let dev = &*cl.dev;
            if let Ok(mut gpu) = dev.gpu.lock() {
                let _ = gpu.flush_virgl();
                if !src_res_ptr.is_null() && (*src_res_ptr).host_res_id != 0 && gpu.ctx_id != 0 {
                    let r = &*src_res_ptr;
                    if r.is_primary {
                        let _ = escape_flush_scanout(
                            gpu.transport.as_mut(),
                            0,
                            r.host_res_id,
                            VirtioGpuRect {
                                x: 0,
                                y: 0,
                                width: r.width,
                                height: r.height,
                            },
                        );
                    }
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_begin_query(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_qh: D3D12DDI_HQUERYHEAP,
    qtype: UINT,
    index: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::BeginQuery {
            qh: read_drv_ptr(h_qh.pDrvPrivate),
            query_type: qtype,
            index,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_end_query(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_qh: D3D12DDI_HQUERYHEAP,
    qtype: UINT,
    index: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::EndQuery {
            qh: read_drv_ptr(h_qh.pDrvPrivate),
            query_type: qtype,
            index,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_resolve_query_data(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_qh: D3D12DDI_HQUERYHEAP,
    qtype: UINT,
    start: UINT,
    count: UINT,
    h_dst: D3D12DDI_HRESOURCE,
    dst_offset: u64,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::ResolveQueryData {
            qh: read_drv_ptr(h_qh.pDrvPrivate),
            query_type: qtype,
            start,
            count,
            dst_res: read_drv_ptr(h_dst.pDrvPrivate),
            dst_offset,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_predication(
    _h_cl: D3D12DDI_HCOMMANDLIST,
    _h_res: D3D12DDI_HRESOURCE,
    _offset: u64,
    _op: UINT,
) {
}

pub(super) unsafe extern "system" fn d3d12_cl_ia_set_topology(h_cl: D3D12DDI_HCOMMANDLIST, topo: UINT) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::IaSetTopology(topo));
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_rs_set_viewports(
    h_cl: D3D12DDI_HCOMMANDLIST,
    count: UINT,
    vps: *const D3D12DDI_VIEWPORT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if !vps.is_null() && count > 0 {
            let slice = core::slice::from_raw_parts(vps, (count as usize).min(16));
            cl.cmds.push(RecordedCmd::RsSetViewports(slice.to_vec()));
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_rs_set_scissor_rects(
    h_cl: D3D12DDI_HCOMMANDLIST,
    count: UINT,
    rects: *const RECT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if !rects.is_null() && count > 0 {
            let slice = core::slice::from_raw_parts(rects, (count as usize).min(16));
            cl.cmds.push(RecordedCmd::RsSetScissorRects(slice.to_vec()));
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_om_set_blend_factor(
    h_cl: D3D12DDI_HCOMMANDLIST,
    factor: *const [f32; 4],
) {
    if let Some(cl) = get_cl(h_cl) {
        if !factor.is_null() {
            cl.cmds.push(RecordedCmd::OmSetBlendFactor(*factor));
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_om_set_stencil_ref(h_cl: D3D12DDI_HCOMMANDLIST, val: UINT) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::OmSetStencilRef(val));
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_pipeline_state(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_pso: D3D12DDI_HPIPELINESTATE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetPipelineState(read_drv_ptr(
            h_pso.pDrvPrivate,
        )));
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_descriptor_heaps(
    _h_cl: D3D12DDI_HCOMMANDLIST,
    _num_heaps: UINT,
    _heaps: *mut D3D12DDI_HDESCRIPTORHEAP,
) {
    // GPU descriptor handles directly address `D3D12Descriptor` slots inside their owning heap.
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_signature(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_rs: D3D12DDI_HROOTSIGNATURE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootSignature {
            is_compute: true,
            root_sig: read_drv_ptr(h_rs.pDrvPrivate),
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_signature(
    h_cl: D3D12DDI_HCOMMANDLIST,
    h_rs: D3D12DDI_HROOTSIGNATURE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootSignature {
            is_compute: false,
            root_sig: read_drv_ptr(h_rs.pDrvPrivate),
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_descriptor_table(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    base: D3D12DDI_GPU_DESCRIPTOR_HANDLE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootDescriptorTable {
            is_compute: true,
            param_idx,
            base_gpu_ptr: base.ptr,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_descriptor_table(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    base: D3D12DDI_GPU_DESCRIPTOR_HANDLE,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootDescriptorTable {
            is_compute: false,
            param_idx,
            base_gpu_ptr: base.ptr,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_32bit_constant(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    src_data: UINT,
    dest_offset: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRoot32BitConstants {
            is_compute: true,
            param_idx,
            dest_offset,
            values: vec![src_data],
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_32bit_constant(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    src_data: UINT,
    dest_offset: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRoot32BitConstants {
            is_compute: false,
            param_idx,
            dest_offset,
            values: vec![src_data],
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_32bit_constants(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    num_values: UINT,
    p_data: *const core::ffi::c_void,
    dest_offset: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if !p_data.is_null() && num_values > 0 {
            let slice = core::slice::from_raw_parts(p_data as *const u32, num_values as usize);
            cl.cmds.push(RecordedCmd::SetRoot32BitConstants {
                is_compute: true,
                param_idx,
                dest_offset,
                values: slice.to_vec(),
            });
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_32bit_constants(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    num_values: UINT,
    p_data: *const core::ffi::c_void,
    dest_offset: UINT,
) {
    if let Some(cl) = get_cl(h_cl) {
        if !p_data.is_null() && num_values > 0 {
            let slice = core::slice::from_raw_parts(p_data as *const u32, num_values as usize);
            cl.cmds.push(RecordedCmd::SetRoot32BitConstants {
                is_compute: false,
                param_idx,
                dest_offset,
                values: slice.to_vec(),
            });
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_cbv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: true,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_CBV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_cbv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: false,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_CBV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_srv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: true,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_SRV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_srv(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: false,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_SRV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_compute_root_uav(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: true,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_UAV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_graphics_root_uav(
    h_cl: D3D12DDI_HCOMMANDLIST,
    param_idx: UINT,
    loc: D3D12DDI_GPU_VIRTUAL_ADDRESS,
) {
    if let Some(cl) = get_cl(h_cl) {
        cl.cmds.push(RecordedCmd::SetRootBufferView {
            is_compute: false,
            kind: D3D12DDI_ROOT_PARAMETER_TYPE_UAV,
            param_idx,
            gpu_va: loc,
        });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_ia_set_index_buffer(
    h_cl: D3D12DDI_HCOMMANDLIST,
    p_desc: *const D3D12DDI_INDEX_BUFFER_VIEW,
) {
    if let Some(cl) = get_cl(h_cl) {
        let view = if p_desc.is_null() {
            D3D12DDI_INDEX_BUFFER_VIEW::default()
        } else {
            *p_desc
        };
        cl.cmds.push(RecordedCmd::IaSetIndexBuffer(view));
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_ia_set_vertex_buffers(
    h_cl: D3D12DDI_HCOMMANDLIST,
    start_slot: UINT,
    num_views: UINT,
    p_views: *const D3D12DDI_VERTEX_BUFFER_VIEW,
) {
    if let Some(cl) = get_cl(h_cl) {
        let views = if !p_views.is_null() && num_views > 0 {
            core::slice::from_raw_parts(p_views, (num_views as usize).min(16)).to_vec()
        } else {
            Vec::new()
        };
        cl.cmds.push(RecordedCmd::IaSetVertexBuffers { start_slot, views });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_so_set_targets(
    _h_cl: D3D12DDI_HCOMMANDLIST,
    _start_slot: UINT,
    _num_views: UINT,
    _p_views: *const D3D12DDI_STREAM_OUTPUT_BUFFER_VIEW,
) {
}

pub(super) unsafe extern "system" fn d3d12_cl_om_set_render_targets(
    h_cl: D3D12DDI_HCOMMANDLIST,
    num_rtvs: UINT,
    p_rtvs: *const D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    single_range: BOOL,
    p_dsv: *const D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if let Some(cl) = get_cl(h_cl) {
        let mut rtvs = Vec::with_capacity((num_rtvs as usize).min(8));
        if !p_rtvs.is_null() && num_rtvs > 0 {
            let n = (num_rtvs as usize).min(8);
            if single_range != 0 {
                let base = (*p_rtvs).ptr as *const D3D12Descriptor;
                if !base.is_null() {
                    for i in 0..n {
                        rtvs.push(*base.add(i));
                    }
                }
            } else {
                for i in 0..n {
                    let h = *p_rtvs.add(i);
                    if h.ptr != 0 {
                        rtvs.push(*(h.ptr as *const D3D12Descriptor));
                    } else {
                        rtvs.push(D3D12Descriptor::default());
                    }
                }
            }
        }
        let dsv = if !p_dsv.is_null() && (*p_dsv).ptr != 0 {
            Some(*((*p_dsv).ptr as *const D3D12Descriptor))
        } else {
            None
        };
        cl.cmds.push(RecordedCmd::OmSetRenderTargets { rtvs, dsv });
    }
}

pub(super) unsafe extern "system" fn d3d12_cl_set_marker(_h_cl: D3D12DDI_HCOMMANDLIST, _val: u64) {}

pub(super) unsafe extern "system" fn d3d12_cl_clear_root_arguments(_h_cl: D3D12DDI_HCOMMANDLIST) {}

// ---------------------------------------------------------------------------
// Command Queue Replay Engine (`ExecuteCommandLists`, `SignalFence`, `WaitForFence`)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct RootArgSlots {
    pub(super) tables: HashMap<u32, u64>,
    pub(super) constants: HashMap<u32, Vec<u32>>,
    pub(super) buffer_views: HashMap<u32, (u32, u64)>, // param_idx -> (kind, gpu_va)
}

pub(super) struct ReplayState {
    pub(super) pso: *mut D3D12PipelineState,
    pub(super) gfx_root_sig: *mut D3D12RootSignature,
    pub(super) cmp_root_sig: *mut D3D12RootSignature,
    pub(super) gfx_args: RootArgSlots,
    pub(super) cmp_args: RootArgSlots,
    pub(super) topology: u32,
    pub(super) vbs: [D3D12DDI_VERTEX_BUFFER_VIEW; 16],
    pub(super) ib: D3D12DDI_INDEX_BUFFER_VIEW,
    pub(super) rtvs: Vec<D3D12Descriptor>,
    pub(super) dsv: Option<D3D12Descriptor>,
}

impl Default for ReplayState {
    fn default() -> Self {
        Self {
            pso: core::ptr::null_mut(),
            gfx_root_sig: core::ptr::null_mut(),
            cmp_root_sig: core::ptr::null_mut(),
            gfx_args: RootArgSlots::default(),
            cmp_args: RootArgSlots::default(),
            topology: 4, // TRIANGLELIST
            vbs: [D3D12DDI_VERTEX_BUFFER_VIEW::default(); 16],
            ib: D3D12DDI_INDEX_BUFFER_VIEW::default(),
            rtvs: Vec::new(),
            dsv: None,
        }
    }
}

pub(super) unsafe fn upload_cpu_buffer_range(gpu: &mut D3D12GpuState, res_ptr: *mut D3D12Resource, offset: u64, len: u64) {
    if res_ptr.is_null() || gpu.ctx_id == 0 || len == 0 {
        return;
    }
    let r = &*res_ptr;
    if !r.is_cpu_visible || r.cpu_ptr.is_null() || r.host_res_id == 0 {
        return;
    }
    let off = (offset as usize).min(r.byte_size as usize);
    let max_len = (r.byte_size as usize).saturating_sub(off);
    let bytes_to_copy = (len as usize).min(max_len);
    if bytes_to_copy == 0 {
        return;
    }
    let slice = core::slice::from_raw_parts(r.cpu_ptr.add(off), bytes_to_copy);
    if bytes_to_copy <= 32 * 1024 {
        gpu.encoder.resource_inline_write(
            r.host_res_id,
            0,
            0,
            bytes_to_copy as u32,
            0,
            off as u32,
            0,
            0,
            bytes_to_copy as u32,
            1,
            1,
            slice,
        );
    } else {
        let _ = gpu.flush_virgl();
        let ctx_id = gpu.ctx_id;
        let _ = escape_transfer_to_host_3d(
            gpu.transport.as_mut(),
            ctx_id,
            r.host_res_id,
            VirtioGpuBox {
                x: off as u32,
                y: 0,
                z: 0,
                w: bytes_to_copy as u32,
                h: 1,
                d: 1,
            },
            0,
            0,
            bytes_to_copy as u32,
            0,
            slice,
        );
    }
}

pub(super) fn visibility_matches_stage(vis: u32, stage: PipeShaderType) -> bool {
    match vis {
        D3D12DDI_SHADER_VISIBILITY_ALL => true,
        D3D12DDI_SHADER_VISIBILITY_VERTEX => stage == PipeShaderType::Vertex,
        D3D12DDI_SHADER_VISIBILITY_HULL => stage == PipeShaderType::TessCtrl,
        D3D12DDI_SHADER_VISIBILITY_DOMAIN => stage == PipeShaderType::TessEval,
        D3D12DDI_SHADER_VISIBILITY_GEOMETRY => stage == PipeShaderType::Geometry,
        D3D12DDI_SHADER_VISIBILITY_PIXEL => stage == PipeShaderType::Fragment,
        _ => true,
    }
}

pub(super) fn lookup_tgsi_slot(map: &[(u32, u32, u32)], space: u32, reg: u32) -> Option<u32> {
    for &(s, r, slot) in map {
        if s == space && r == reg {
            return Some(slot);
        }
    }
    None
}

pub(super) unsafe fn bind_root_signature_for_stage(
    gpu: &mut D3D12GpuState,
    rs_ptr: *mut D3D12RootSignature,
    args: &RootArgSlots,
    shader: &D3D12Shader,
) {
    if rs_ptr.is_null() {
        return;
    }
    let rs = &*rs_ptr;
    let stage = shader.stage;
    let mut bound_srvs = [0u32; 32];
    let mut max_srv = 0usize;
    let mut bound_samps = [0u32; 32];
    let mut bound_uavs = [VirglShaderBuffer::default(); 16];
    let mut max_uav = 0usize;

    // 1. Static samplers
    for ss in &rs.static_samplers {
        if visibility_matches_stage(ss.visibility, stage) {
            if let Some(slot) = lookup_tgsi_slot(&shader.sampler_bindings, ss.reg_space, ss.shader_reg)
            {
                if (slot as usize) < bound_samps.len() {
                    bound_samps[slot as usize] = ss.virgl_handle;
                }
            }
        }
    }

    // 2. Root parameters
    for (pidx, param) in rs.params.iter().enumerate() {
        let pidx_u32 = pidx as u32;
        match param {
            RootParamDef::Constants {
                shader_reg,
                reg_space,
                num_32bit_values,
                visibility,
            } => {
                if !visibility_matches_stage(*visibility, stage) {
                    continue;
                }
                let slot = lookup_tgsi_slot(&shader.cbv_bindings, *reg_space, *shader_reg)
                    .unwrap_or(*shader_reg);
                if let Some(vals) = args.constants.get(&pidx_u32) {
                    let count = (*num_32bit_values as usize).max(vals.len()).clamp(1, 64);
                    let mut padded = vec![0u32; align_up_u32(count as u32, 4) as usize];
                    for (i, &v) in vals.iter().take(padded.len()).enumerate() {
                        padded[i] = v;
                    }
                    let ubo_res = gpu.ensure_root_const_ubo();
                    if ubo_res != 0 {
                        let bytes = core::slice::from_raw_parts(
                            padded.as_ptr() as *const u8,
                            padded.len() * 4,
                        );
                        let ubo_off = (slot.min(15)) * 256;
                        gpu.encoder.resource_inline_write(
                            ubo_res,
                            0,
                            0,
                            bytes.len() as u32,
                            0,
                            ubo_off,
                            0,
                            0,
                            bytes.len() as u32,
                            1,
                            1,
                            bytes,
                        );
                        gpu.encoder.set_uniform_buffer(
                            stage,
                            slot + 1,
                            ubo_off,
                            bytes.len() as u32,
                            ubo_res,
                        );
                    }
                }
            }
            RootParamDef::Cbv {
                shader_reg,
                reg_space,
                visibility,
            } => {
                if !visibility_matches_stage(*visibility, stage) {
                    continue;
                }
                if let Some(&(_, va)) = args.buffer_views.get(&pidx_u32) {
                    if let Some((res_ptr, off)) = gpu.resolve_gpu_va(va) {
                        let r = &*res_ptr;
                        let sz = r.byte_size.saturating_sub(off).min(65536) as u32;
                        upload_cpu_buffer_range(gpu, res_ptr, off, sz as u64);
                        let slot = lookup_tgsi_slot(&shader.cbv_bindings, *reg_space, *shader_reg)
                            .unwrap_or(*shader_reg);
                        if r.host_res_id != 0 {
                            gpu.encoder.set_uniform_buffer(
                                stage,
                                slot + 1,
                                off as u32,
                                sz.max(16),
                                r.host_res_id,
                            );
                        }
                    }
                }
            }
            RootParamDef::Srv {
                shader_reg,
                reg_space,
                visibility,
            } => {
                if !visibility_matches_stage(*visibility, stage) {
                    continue;
                }
                if let Some(&(_, va)) = args.buffer_views.get(&pidx_u32) {
                    if let Some((res_ptr, off)) = gpu.resolve_gpu_va(va) {
                        let r = &*res_ptr;
                        let len = r.byte_size.saturating_sub(off);
                        upload_cpu_buffer_range(gpu, res_ptr, off, len);
                        let slot = lookup_tgsi_slot(&shader.srv_bindings, *reg_space, *shader_reg)
                            .unwrap_or(*shader_reg) as usize;
                        if slot < 32 && r.host_res_id != 0 {
                            let last = (off.saturating_add(len).saturating_sub(1)) as u32;
                            let key = (r.host_res_id, PipeFormat::R32Uint as u32, off as u32, last, 0, 0);
                            let sv_h = if let Some(&h) = gpu.scratch_srv_handles.get(&key) {
                                h
                            } else {
                                let h = gpu.alloc_obj();
                                gpu.encoder.create_buffer_sampler_view(
                                    h,
                                    r.host_res_id,
                                    PipeFormat::R32Uint,
                                    off as u32,
                                    last,
                                    [0, 1, 2, 3],
                                );
                                gpu.scratch_srv_handles.insert(key, h);
                                h
                            };
                            bound_srvs[slot] = sv_h;
                            max_srv = max_srv.max(slot + 1);
                        }
                    }
                }
            }
            RootParamDef::Uav {
                shader_reg,
                reg_space,
                visibility,
            } => {
                if !visibility_matches_stage(*visibility, stage) {
                    continue;
                }
                if let Some(&(_, va)) = args.buffer_views.get(&pidx_u32) {
                    if let Some((res_ptr, off)) = gpu.resolve_gpu_va(va) {
                        let r = &*res_ptr;
                        let len = r.byte_size.saturating_sub(off) as u32;
                        upload_cpu_buffer_range(gpu, res_ptr, off, len as u64);
                        let slot = lookup_tgsi_slot(&shader.uav_bindings, *reg_space, *shader_reg)
                            .unwrap_or(*shader_reg) as usize;
                        if slot < 16 && r.host_res_id != 0 {
                            bound_uavs[slot] = VirglShaderBuffer {
                                offset: off as u32,
                                length: len.max(4),
                                res_handle: r.host_res_id,
                            };
                            max_uav = max_uav.max(slot + 1);
                        }
                    }
                }
            }
            RootParamDef::DescriptorTable { ranges, visibility } => {
                if !visibility_matches_stage(*visibility, stage) {
                    continue;
                }
                let Some(&base_ptr) = args.tables.get(&pidx_u32) else {
                    continue;
                };
                if base_ptr == 0 {
                    continue;
                }
                let base_desc = base_ptr as *const D3D12Descriptor;
                for rg in ranges {
                    let count = rg.NumDescriptors.min(64);
                    for j in 0..count {
                        let d = &*base_desc.add((rg.OffsetInDescriptorsFromTableStart + j) as usize);
                        let reg = rg.BaseShaderRegister + j;
                        match rg.RangeType {
                            D3D12DDI_DESCRIPTOR_RANGE_TYPE_CBV => {
                                if d.kind == DescriptorKind::Cbv as u32 && d.gpu_va_or_first_elem != 0 {
                                    if let Some((res_ptr, off)) = gpu.resolve_gpu_va(d.gpu_va_or_first_elem) {
                                        let r = &*res_ptr;
                                        let sz = d.num_elems_or_size.max(16);
                                        upload_cpu_buffer_range(gpu, res_ptr, off, sz as u64);
                                        if let Some(slot) =
                                            lookup_tgsi_slot(&shader.cbv_bindings, rg.RegisterSpace, reg)
                                        {
                                            if r.host_res_id != 0 {
                                                gpu.encoder.set_uniform_buffer(
                                                    stage,
                                                    slot + 1,
                                                    off as u32,
                                                    sz,
                                                    r.host_res_id,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            D3D12DDI_DESCRIPTOR_RANGE_TYPE_SRV => {
                                if d.kind == DescriptorKind::Srv as u32 && d.virgl_handle != 0 {
                                    if d.res_ptr != 0 {
                                        let rp = d.res_ptr as *mut D3D12Resource;
                                        upload_cpu_buffer_range(gpu, rp, 0, (*rp).byte_size);
                                    }
                                    if let Some(slot) =
                                        lookup_tgsi_slot(&shader.srv_bindings, rg.RegisterSpace, reg)
                                    {
                                        if (slot as usize) < 32 {
                                            bound_srvs[slot as usize] = d.virgl_handle;
                                            max_srv = max_srv.max(slot as usize + 1);
                                        }
                                    }
                                }
                            }
                            D3D12DDI_DESCRIPTOR_RANGE_TYPE_SAMPLER => {
                                if d.kind == DescriptorKind::Sampler as u32 && d.virgl_handle != 0 {
                                    if let Some(slot) =
                                        lookup_tgsi_slot(&shader.sampler_bindings, rg.RegisterSpace, reg)
                                    {
                                        if (slot as usize) < 32 {
                                            bound_samps[slot as usize] = d.virgl_handle;
                                        }
                                    }
                                }
                            }
                            D3D12DDI_DESCRIPTOR_RANGE_TYPE_UAV => {
                                if d.kind == DescriptorKind::Uav as u32 && d.res_ptr != 0 {
                                    let rp = d.res_ptr as *mut D3D12Resource;
                                    let r = &*rp;
                                    upload_cpu_buffer_range(gpu, rp, 0, r.byte_size);
                                    if let Some(slot) =
                                        lookup_tgsi_slot(&shader.uav_bindings, rg.RegisterSpace, reg)
                                    {
                                        if (slot as usize) < 16 && r.host_res_id != 0 {
                                            let elem_bytes = d.stride.max(4);
                                            let off = (d.gpu_va_or_first_elem as u32)
                                                .saturating_mul(elem_bytes);
                                            let len = if d.num_elems_or_size > 0 {
                                                d.num_elems_or_size.saturating_mul(elem_bytes)
                                            } else {
                                                (r.byte_size as u32).saturating_sub(off)
                                            };
                                            bound_uavs[slot as usize] = VirglShaderBuffer {
                                                offset: off,
                                                length: len.max(4),
                                                res_handle: r.host_res_id,
                                            };
                                            max_uav = max_uav.max(slot as usize + 1);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    if max_srv > 0 {
        gpu.encoder.set_sampler_views(stage, 0, &bound_srvs[..max_srv]);
        // Remap D3D12 `(tN, sM)` pairings onto VirGL combined texture unit `tN`.
        let mut unit_samps = [0u32; 32];
        let mut max_samp = 0usize;
        for &(srv_slot, samp_slot) in &shader.sampler_pairs {
            if (srv_slot as usize) < 32 && (samp_slot as usize) < 32 {
                unit_samps[srv_slot as usize] = bound_samps[samp_slot as usize];
                max_samp = max_samp.max(srv_slot as usize + 1);
            }
        }
        if max_samp > 0 {
            gpu.encoder
                .bind_sampler_states(stage, 0, &unit_samps[..max_samp]);
        }
    }
    if max_uav > 0 {
        gpu.encoder.set_shader_buffers(stage, 0, &bound_uavs[..max_uav]);
    }
}

pub(super) unsafe fn bind_graphics_pipeline_and_inputs(gpu: &mut D3D12GpuState, st: &ReplayState) {
    if !st.pso.is_null() {
        let pso = &*st.pso;
        let blend_h = if pso.blend_handle != 0 {
            pso.blend_handle
        } else {
            gpu.default_blend_handle
        };
        let rs_h = if pso.rs_handle != 0 {
            pso.rs_handle
        } else {
            gpu.default_rs_handle
        };
        let dsa_h = if pso.dsa_handle != 0 {
            pso.dsa_handle
        } else {
            gpu.default_dsa_handle
        };
        gpu.encoder.bind_object(VirglObjectType::Blend, blend_h);
        gpu.encoder.set_sample_mask(pso.sample_mask);
        gpu.encoder.bind_object(VirglObjectType::Rasterizer, rs_h);
        gpu.encoder.bind_object(VirglObjectType::Dsa, dsa_h);
        if !pso.element_layout.is_null() && (*pso.element_layout).virgl_handle != 0 {
            gpu.encoder.bind_object(
                VirglObjectType::VertexElements,
                (*pso.element_layout).virgl_handle,
            );
        }
        let rs_ptr = if !st.gfx_root_sig.is_null() {
            st.gfx_root_sig
        } else {
            pso.root_sig
        };
        for &(sh_ptr, stage) in &[
            (pso.vs, PipeShaderType::Vertex),
            (pso.ps, PipeShaderType::Fragment),
            (pso.gs, PipeShaderType::Geometry),
            (pso.hs, PipeShaderType::TessCtrl),
            (pso.ds, PipeShaderType::TessEval),
        ] {
            if !sh_ptr.is_null() && (*sh_ptr).virgl_handle != 0 {
                gpu.encoder.bind_shader((*sh_ptr).virgl_handle, stage);
                bind_root_signature_for_stage(gpu, rs_ptr, &st.gfx_args, &*sh_ptr);
            } else {
                gpu.encoder.bind_shader(0, stage);
            }
        }
    }

    // Bind vertex buffers (uploading any CPU-visible Upload heap buffers first).
    let mut vbs = [VirglVertexBuffer {
        stride: 0,
        offset: 0,
        res_handle: 0,
    }; 16];
    let mut max_vb = 0usize;
    for (slot, v) in st.vbs.iter().enumerate() {
        if v.BufferLocation != 0 && v.SizeInBytes > 0 {
            if let Some((res_ptr, off)) = gpu.resolve_gpu_va(v.BufferLocation) {
                upload_cpu_buffer_range(gpu, res_ptr, off, v.SizeInBytes as u64);
                vbs[slot] = VirglVertexBuffer {
                    stride: v.StrideInBytes,
                    offset: off as u32,
                    res_handle: (*res_ptr).host_res_id,
                };
                max_vb = slot + 1;
            }
        }
    }
    if max_vb > 0 {
        gpu.encoder.set_vertex_buffers(&vbs[..max_vb]);
    }

    // Bind framebuffer (RTVs + DSV).
    let mut cbufs = [0u32; 8];
    let mut ccnt = 0usize;
    for (i, d) in st.rtvs.iter().take(8).enumerate() {
        cbufs[i] = d.virgl_handle;
        if d.virgl_handle != 0 {
            ccnt = i + 1;
        }
    }
    let zsurf = st.dsv.map_or(0, |d| d.virgl_handle);
    gpu.encoder.set_framebuffer_state(zsurf, &cbufs[..ccnt]);
}

pub(super) unsafe fn replay_command_list(
    gpu: &mut D3D12GpuState,
    cl: &D3D12CommandList,
    st: &mut ReplayState,
    dirty_readbacks: &mut Vec<(*mut D3D12Resource, u64, u64)>,
) {
    for cmd in &cl.cmds {
        match cmd {
            RecordedCmd::SetPipelineState(pso) => {
                st.pso = *pso;
            }
            RecordedCmd::SetRootSignature {
                is_compute,
                root_sig,
            } => {
                if *is_compute {
                    st.cmp_root_sig = *root_sig;
                    st.cmp_args = RootArgSlots::default();
                } else {
                    st.gfx_root_sig = *root_sig;
                    st.gfx_args = RootArgSlots::default();
                }
            }
            RecordedCmd::SetRootDescriptorTable {
                is_compute,
                param_idx,
                base_gpu_ptr,
            } => {
                let slots = if *is_compute {
                    &mut st.cmp_args
                } else {
                    &mut st.gfx_args
                };
                slots.tables.insert(*param_idx, *base_gpu_ptr);
            }
            RecordedCmd::SetRoot32BitConstants {
                is_compute,
                param_idx,
                dest_offset,
                values,
            } => {
                let slots = if *is_compute {
                    &mut st.cmp_args
                } else {
                    &mut st.gfx_args
                };
                let entry = slots.constants.entry(*param_idx).or_default();
                let need = (*dest_offset as usize).saturating_add(values.len());
                if entry.len() < need {
                    entry.resize(need, 0);
                }
                for (i, &v) in values.iter().enumerate() {
                    entry[*dest_offset as usize + i] = v;
                }
            }
            RecordedCmd::SetRootBufferView {
                is_compute,
                kind,
                param_idx,
                gpu_va,
            } => {
                let slots = if *is_compute {
                    &mut st.cmp_args
                } else {
                    &mut st.gfx_args
                };
                slots.buffer_views.insert(*param_idx, (*kind, *gpu_va));
            }
            RecordedCmd::IaSetTopology(t) => st.topology = *t,
            RecordedCmd::IaSetVertexBuffers { start_slot, views } => {
                for (i, v) in views.iter().enumerate() {
                    let s = (*start_slot as usize) + i;
                    if s < 16 {
                        st.vbs[s] = *v;
                    }
                }
            }
            RecordedCmd::IaSetIndexBuffer(ib) => st.ib = *ib,
            RecordedCmd::RsSetViewports(vps) => {
                let mapped: Vec<VirglViewport> = vps
                    .iter()
                    .map(|v| {
                        VirglViewport::from_d3d11(
                            v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth,
                        )
                    })
                    .collect();
                if !mapped.is_empty() {
                    gpu.encoder.set_viewport_state(0, &mapped);
                }
            }
            RecordedCmd::RsSetScissorRects(rects) => {
                let mapped: Vec<VirglScissor> = rects
                    .iter()
                    .map(|r| {
                        let minx = r.left.clamp(0, 65535) as u16;
                        let miny = r.top.clamp(0, 65535) as u16;
                        VirglScissor {
                            minx,
                            miny,
                            maxx: (r.right.clamp(0, 65535) as u16).max(minx),
                            maxy: (r.bottom.clamp(0, 65535) as u16).max(miny),
                        }
                    })
                    .collect();
                if !mapped.is_empty() {
                    gpu.encoder.set_scissor_state(0, &mapped);
                }
            }
            RecordedCmd::OmSetRenderTargets { rtvs, dsv } => {
                st.rtvs = rtvs.clone();
                st.dsv = *dsv;
            }
            RecordedCmd::OmSetBlendFactor(rgba) => gpu.encoder.set_blend_color(*rgba),
            RecordedCmd::OmSetStencilRef(r) => {
                let v = (*r & 0xff) as u8;
                gpu.encoder.set_stencil_ref(v, v);
            }
            RecordedCmd::ClearRenderTargetView { desc, rgba, rects } => {
                if desc.virgl_handle == 0 {
                    continue;
                }
                if rects.is_empty() {
                    gpu.encoder
                        .bind_object(VirglObjectType::Blend, gpu.default_blend_handle);
                    gpu.encoder
                        .bind_object(VirglObjectType::Rasterizer, gpu.default_rs_handle);
                    gpu.encoder
                        .set_framebuffer_state(0, &[desc.virgl_handle]);
                    gpu.encoder.clear(PipeClearFlags::COLOR0, *rgba, 1.0, 0);
                } else {
                    let words = [
                        rgba[0].to_bits(),
                        rgba[1].to_bits(),
                        rgba[2].to_bits(),
                        rgba[3].to_bits(),
                    ];
                    for r in rects {
                        if r.right > r.left && r.bottom > r.top {
                            let x = r.left.max(0) as u32;
                            let y = r.top.max(0) as u32;
                            gpu.encoder.clear_surface(
                                desc.virgl_handle,
                                PipeClearFlags::COLOR0,
                                words,
                                x,
                                y,
                                (r.right - r.left.max(0)) as u32,
                                (r.bottom - r.top.max(0)) as u32,
                                false,
                            );
                        }
                    }
                }
            }
            RecordedCmd::ClearDepthStencilView {
                desc,
                flags,
                depth,
                stencil,
                rects,
            } => {
                if desc.virgl_handle == 0 {
                    continue;
                }
                let mut mask = 0u32;
                if (*flags & 1) != 0 {
                    mask |= PipeClearFlags::DEPTH;
                }
                if (*flags & 2) != 0 {
                    mask |= PipeClearFlags::STENCIL;
                }
                if mask == 0 {
                    continue;
                }
                if rects.is_empty() {
                    gpu.encoder
                        .bind_object(VirglObjectType::Dsa, gpu.default_dsa_handle);
                    gpu.encoder
                        .bind_object(VirglObjectType::Rasterizer, gpu.default_rs_handle);
                    gpu.encoder.set_framebuffer_state(desc.virgl_handle, &[]);
                    gpu.encoder
                        .clear(mask, [0.0; 4], *depth as f64, *stencil as u32);
                } else {
                    let db = (*depth as f64).to_bits();
                    let words = [(db & 0xffff_ffff) as u32, (db >> 32) as u32, *stencil as u32, 0];
                    for r in rects {
                        if r.right > r.left && r.bottom > r.top {
                            gpu.encoder.clear_surface(
                                desc.virgl_handle,
                                mask,
                                words,
                                r.left.max(0) as u32,
                                r.top.max(0) as u32,
                                (r.right - r.left.max(0)) as u32,
                                (r.bottom - r.top.max(0)) as u32,
                                false,
                            );
                        }
                    }
                }
            }
            RecordedCmd::ClearUavUint {
                desc,
                res_ptr,
                values,
            } => {
                if !res_ptr.is_null() && (**res_ptr).host_res_id != 0 {
                    let r = &**res_ptr;
                    let lvl = desc.mip_slice;
                    gpu.encoder.clear_texture(
                        r.host_res_id,
                        lvl,
                        0,
                        0,
                        0,
                        (r.width >> lvl).max(1),
                        (r.height >> lvl).max(1),
                        (r.depth >> lvl).max(1).max(r.array_size),
                        *values,
                    );
                }
            }
            RecordedCmd::ClearUavFloat {
                desc,
                res_ptr,
                values,
            } => {
                if !res_ptr.is_null() && (**res_ptr).host_res_id != 0 {
                    let r = &**res_ptr;
                    let lvl = desc.mip_slice;
                    gpu.encoder.clear_texture(
                        r.host_res_id,
                        lvl,
                        0,
                        0,
                        0,
                        (r.width >> lvl).max(1),
                        (r.height >> lvl).max(1),
                        (r.depth >> lvl).max(1).max(r.array_size),
                        [
                            values[0].to_bits(),
                            values[1].to_bits(),
                            values[2].to_bits(),
                            values[3].to_bits(),
                        ],
                    );
                }
            }
            RecordedCmd::DrawInstanced {
                vertex_count,
                instance_count,
                start_vertex,
                start_instance,
            } => {
                bind_graphics_pipeline_and_inputs(gpu, st);
                let (mode, patch_verts) = map_d3d12_topology(st.topology);
                gpu.encoder.draw_vbo(&VirglDrawVbo {
                    start: *start_vertex,
                    count: *vertex_count,
                    mode,
                    indexed: false,
                    instance_count: (*instance_count).max(1),
                    index_bias: 0,
                    start_instance: *start_instance,
                    vertices_per_patch: patch_verts,
                    ..VirglDrawVbo::default()
                });
            }
            RecordedCmd::DrawIndexedInstanced {
                index_count,
                instance_count,
                start_index,
                base_vertex,
                start_instance,
            } => {
                bind_graphics_pipeline_and_inputs(gpu, st);
                if let Some((ib_res, ib_off)) = gpu.resolve_gpu_va(st.ib.BufferLocation) {
                    upload_cpu_buffer_range(gpu, ib_res, ib_off, st.ib.SizeInBytes as u64);
                    let index_size = if st.ib.Format == DxgiFormat::R16Uint as u32 {
                        2u32
                    } else {
                        4u32
                    };
                    gpu.encoder
                        .set_index_buffer((*ib_res).host_res_id, index_size, ib_off as u32);
                    let (mode, patch_verts) = map_d3d12_topology(st.topology);
                    gpu.encoder.draw_vbo(&VirglDrawVbo {
                        start: *start_index,
                        count: *index_count,
                        mode,
                        indexed: true,
                        instance_count: (*instance_count).max(1),
                        index_bias: *base_vertex,
                        start_instance: *start_instance,
                        vertices_per_patch: patch_verts,
                        ..VirglDrawVbo::default()
                    });
                }
            }
            RecordedCmd::Dispatch { x, y, z } => {
                if !st.pso.is_null() {
                    let pso = &*st.pso;
                    if !pso.cs.is_null() && (*pso.cs).virgl_handle != 0 {
                        let cs = &*pso.cs;
                        let rs_ptr = if !st.cmp_root_sig.is_null() {
                            st.cmp_root_sig
                        } else {
                            pso.root_sig
                        };
                        gpu.encoder
                            .bind_shader(cs.virgl_handle, PipeShaderType::Compute);
                        bind_root_signature_for_stage(gpu, rs_ptr, &st.cmp_args, cs);
                        gpu.encoder
                            .launch_grid(cs.cs_block_size, [(*x).max(1), (*y).max(1), (*z).max(1)]);
                        gpu.encoder.memory_barrier(0xFFFF_FFFF);
                    }
                }
            }
            RecordedCmd::ExecuteBundle(bundle_ptr) => {
                if !bundle_ptr.is_null() {
                    replay_command_list(gpu, &**bundle_ptr, st, dirty_readbacks);
                }
            }
            RecordedCmd::ExecuteIndirect {
                sig,
                max_count,
                arg_res,
                arg_offset,
                cnt_res,
                cnt_offset,
            } => {
                if sig.is_null() || arg_res.is_null() || *max_count == 0 {
                    continue;
                }
                let sig_ref = &**sig;
                let stride = (sig_ref.byte_stride as usize).max(16);
                let mut draw_count = *max_count as usize;
                if !cnt_res.is_null() {
                    let mut cnt_bytes = [0u8; 4];
                    if read_resource_bytes_for_replay(gpu, *cnt_res, *cnt_offset, &mut cnt_bytes) {
                        let hw_cnt = u32::from_le_bytes(cnt_bytes) as usize;
                        draw_count = draw_count.min(hw_cnt);
                    }
                }
                if draw_count == 0 {
                    continue;
                }
                let total_bytes = draw_count.saturating_mul(stride);
                let mut buf = vec![0u8; total_bytes];
                if !read_resource_bytes_for_replay(gpu, *arg_res, *arg_offset, &mut buf) {
                    continue;
                }
                let read_u32 = |off: usize| -> u32 {
                    if off + 4 <= buf.len() {
                        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
                    } else {
                        0
                    }
                };
                let read_u64 = |off: usize| -> u64 {
                    if off + 8 <= buf.len() {
                        u64::from_le_bytes([
                            buf[off],
                            buf[off + 1],
                            buf[off + 2],
                            buf[off + 3],
                            buf[off + 4],
                            buf[off + 5],
                            buf[off + 6],
                            buf[off + 7],
                        ])
                    } else {
                        0
                    }
                };
                for cmd_idx in 0..draw_count {
                    let mut cur = cmd_idx * stride;
                    for arg_desc in &sig_ref.args {
                        match arg_desc.Type {
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_VERTEX_BUFFER_VIEW => {
                                let slot = (arg_desc.u.Slot as usize).min(15);
                                st.vbs[slot] = D3D12DDI_VERTEX_BUFFER_VIEW {
                                    BufferLocation: read_u64(cur),
                                    SizeInBytes: read_u32(cur + 8),
                                    StrideInBytes: read_u32(cur + 12),
                                };
                                cur += 16;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_INDEX_BUFFER_VIEW => {
                                st.ib = D3D12DDI_INDEX_BUFFER_VIEW {
                                    BufferLocation: read_u64(cur),
                                    SizeInBytes: read_u32(cur + 8),
                                    Format: read_u32(cur + 12),
                                };
                                cur += 16;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_CONSTANT => {
                                let c = arg_desc.u.Constant;
                                let cnt = c.Num32BitValuesToSet as usize;
                                let vals: Vec<u32> = (0..cnt).map(|k| read_u32(cur + k * 4)).collect();
                                let entry = st.gfx_args.constants.entry(c.RootParameterIndex).or_default();
                                let need = (c.DestOffsetIn32BitValues as usize) + vals.len();
                                if entry.len() < need {
                                    entry.resize(need, 0);
                                }
                                for (k, v) in vals.into_iter().enumerate() {
                                    entry[c.DestOffsetIn32BitValues as usize + k] = v;
                                }
                                cur += cnt * 4;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_CONSTANT_BUFFER_VIEW => {
                                let va = read_u64(cur);
                                st.gfx_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (0, va));
                                st.cmp_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (0, va));
                                cur += 8;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW => {
                                let va = read_u64(cur);
                                st.gfx_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (1, va));
                                st.cmp_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (1, va));
                                cur += 8;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW => {
                                let va = read_u64(cur);
                                st.gfx_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (2, va));
                                st.cmp_args.buffer_views.insert(arg_desc.u.RootParameterIndex, (2, va));
                                cur += 8;
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_DRAW => {
                                let vcnt = read_u32(cur);
                                let icnt = read_u32(cur + 4);
                                let sv = read_u32(cur + 8);
                                let si = read_u32(cur + 12);
                                cur += 16;
                                bind_graphics_pipeline_and_inputs(gpu, st);
                                let (mode, patch_verts) = map_d3d12_topology(st.topology);
                                gpu.encoder.draw_vbo(&VirglDrawVbo {
                                    start: sv,
                                    count: vcnt,
                                    mode,
                                    indexed: false,
                                    instance_count: icnt.max(1),
                                    index_bias: 0,
                                    start_instance: si,
                                    vertices_per_patch: patch_verts,
                                    ..VirglDrawVbo::default()
                                });
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED => {
                                let idx_cnt = read_u32(cur);
                                let inst_cnt = read_u32(cur + 4);
                                let start_idx = read_u32(cur + 8);
                                let base_vtx = read_u32(cur + 12) as i32;
                                let start_inst = read_u32(cur + 16);
                                cur += 20;
                                bind_graphics_pipeline_and_inputs(gpu, st);
                                if let Some((ib_res, ib_off)) = gpu.resolve_gpu_va(st.ib.BufferLocation) {
                                    upload_cpu_buffer_range(gpu, ib_res, ib_off, st.ib.SizeInBytes as u64);
                                    let index_size = if st.ib.Format == DxgiFormat::R16Uint as u32 { 2 } else { 4 };
                                    gpu.encoder.set_index_buffer((*ib_res).host_res_id, index_size, ib_off as u32);
                                    let (mode, patch_verts) = map_d3d12_topology(st.topology);
                                    gpu.encoder.draw_vbo(&VirglDrawVbo {
                                        start: start_idx,
                                        count: idx_cnt,
                                        mode,
                                        indexed: true,
                                        instance_count: inst_cnt.max(1),
                                        index_bias: base_vtx,
                                        start_instance: start_inst,
                                        vertices_per_patch: patch_verts,
                                        ..VirglDrawVbo::default()
                                    });
                                }
                            }
                            D3D12DDI_INDIRECT_ARGUMENT_TYPE_DISPATCH => {
                                let gx = read_u32(cur);
                                let gy = read_u32(cur + 4);
                                let gz = read_u32(cur + 8);
                                cur += 12;
                                if !st.pso.is_null() {
                                    let pso = &*st.pso;
                                    if !pso.cs.is_null() && (*pso.cs).virgl_handle != 0 {
                                        let cs = &*pso.cs;
                                        let rs_ptr = if !st.cmp_root_sig.is_null() {
                                            st.cmp_root_sig
                                        } else {
                                            pso.root_sig
                                        };
                                        gpu.encoder.bind_shader(cs.virgl_handle, PipeShaderType::Compute);
                                        bind_root_signature_for_stage(gpu, rs_ptr, &st.cmp_args, cs);
                                        gpu.encoder.launch_grid(cs.cs_block_size, [gx.max(1), gy.max(1), gz.max(1)]);
                                        gpu.encoder.memory_barrier(0xFFFF_FFFF);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            RecordedCmd::CopyBufferRegion {
                dst_res,
                dst_offset,
                src_res,
                src_offset,
                num_bytes,
            } => {
                if dst_res.is_null() || src_res.is_null() || *num_bytes == 0 {
                    continue;
                }
                let src = &**src_res;
                let dst = &**dst_res;
                upload_cpu_buffer_range(gpu, *src_res, *src_offset, *num_bytes);
                if src.host_res_id != 0 && dst.host_res_id != 0 {
                    gpu.encoder.resource_copy_region(
                        dst.host_res_id,
                        0,
                        *dst_offset as u32,
                        0,
                        0,
                        src.host_res_id,
                        0,
                        *src_offset as u32,
                        0,
                        0,
                        *num_bytes as u32,
                        1,
                        1,
                    );
                }
                if dst.is_cpu_visible {
                    dirty_readbacks.push((*dst_res, *dst_offset, *num_bytes));
                }
            }
            RecordedCmd::CopyTextureRegion {
                dst_res,
                dst_offset,
                dst_is_subres,
                dst_subres,
                dst_pitched,
                dst_xyz,
                src_res,
                src_offset,
                src_is_subres,
                src_subres,
                src_pitched,
                src_box,
            } => {
                if dst_res.is_null() || src_res.is_null() {
                    continue;
                }
                let src = &**src_res;
                let dst = &**dst_res;
                if *dst_is_subres && *src_is_subres {
                    // Texture -> Texture copy
                    let (dlvl, dslice) = decompose_subresource(*dst_subres, dst.mip_levels);
                    let (slvl, sslice) = decompose_subresource(*src_subres, src.mip_levels);
                    let (sx, sy, sz, sw, sh, sd) = if let Some(b) = src_box {
                        (
                            b.Left.max(0) as u32,
                            b.Top.max(0) as u32,
                            b.Front.max(0) as u32,
                            (b.Right - b.Left).max(1) as u32,
                            (b.Bottom - b.Top).max(1) as u32,
                            (b.Back - b.Front).max(1) as u32,
                        )
                    } else {
                        (
                            0,
                            0,
                            0,
                            (src.width >> slvl).max(1),
                            (src.height >> slvl).max(1),
                            (src.depth >> slvl).max(1),
                        )
                    };
                    if dst.host_res_id != 0 && src.host_res_id != 0 {
                        gpu.encoder.resource_copy_region(
                            dst.host_res_id,
                            dlvl,
                            dst_xyz[0],
                            dst_xyz[1],
                            dst_xyz[2] + dslice,
                            src.host_res_id,
                            slvl,
                            sx,
                            sy,
                            sz + sslice,
                            sw,
                            sh,
                            sd,
                        );
                    }
                } else if *dst_is_subres && !*src_is_subres {
                    // Upload Buffer -> Texture copy
                    if let Some(pl) = src_pitched {
                        if !src.cpu_ptr.is_null() && dst.host_res_id != 0 && gpu.ctx_id != 0 {
                            let (dlvl, dslice) = decompose_subresource(*dst_subres, dst.mip_levels);
                            let (w, h, d) = if let Some(b) = src_box {
                                (
                                    (b.Right - b.Left).max(1) as u32,
                                    (b.Bottom - b.Top).max(1) as u32,
                                    (b.Back - b.Front).max(1) as u32,
                                )
                            } else {
                                (
                                    pl.PhysicalWidth.max(1),
                                    pl.PhysicalHeight.max(1),
                                    pl.PhysicalDepth.max(1),
                                )
                            };
                            let layout = dxgi_format_surface_layout(pl.Format, w, h);
                            let row_stride = pl.Pitch.max(layout.row_pitch);
                            let total = (row_stride as usize)
                                .saturating_mul(layout.num_rows.max(1) as usize)
                                .saturating_mul(d as usize);
                            let off = (*src_offset as usize).min(src.byte_size as usize);
                            let avail = (src.byte_size as usize).saturating_sub(off);
                            let copy_bytes = total.min(avail);
                            if copy_bytes > 0 {
                                let _ = gpu.flush_virgl();
                                let ctx_id = gpu.ctx_id;
                                let data = core::slice::from_raw_parts(src.cpu_ptr.add(off), copy_bytes);
                                let _ = escape_transfer_to_host_3d(
                                    gpu.transport.as_mut(),
                                    ctx_id,
                                    dst.host_res_id,
                                    VirtioGpuBox {
                                        x: dst_xyz[0],
                                        y: dst_xyz[1],
                                        z: dst_xyz[2] + dslice,
                                        w,
                                        h,
                                        d,
                                    },
                                    0,
                                    dlvl,
                                    row_stride,
                                    pl.SlicePitch,
                                    data,
                                );
                            }
                        }
                    }
                } else if !*dst_is_subres && *src_is_subres {
                    // Texture -> Readback Buffer copy!
                    if let Some(pl) = dst_pitched {
                        if !dst.cpu_ptr.is_null() && src.host_res_id != 0 && gpu.ctx_id != 0 {
                            let (slvl, sslice) = decompose_subresource(*src_subres, src.mip_levels);
                            let (sx, sy, sz, w, h, d) = if let Some(b) = src_box {
                                (
                                    b.Left.max(0) as u32,
                                    b.Top.max(0) as u32,
                                    b.Front.max(0) as u32,
                                    (b.Right - b.Left).max(1) as u32,
                                    (b.Bottom - b.Top).max(1) as u32,
                                    (b.Back - b.Front).max(1) as u32,
                                )
                            } else {
                                (
                                    0,
                                    0,
                                    0,
                                    pl.PhysicalWidth.max(1).min((src.width >> slvl).max(1)),
                                    pl.PhysicalHeight.max(1).min((src.height >> slvl).max(1)),
                                    pl.PhysicalDepth.max(1),
                                )
                            };
                            let layout = dxgi_format_surface_layout(pl.Format, w, h);
                            let row_stride = pl.Pitch.max(layout.row_pitch);
                            let total = (row_stride as usize)
                                .saturating_mul(layout.num_rows.max(1) as usize)
                                .saturating_mul(d as usize);
                            let off = (*dst_offset as usize).min(dst.byte_size as usize);
                            let avail = (dst.byte_size as usize).saturating_sub(off);
                            let copy_bytes = total.min(avail);
                            if copy_bytes > 0 {
                                gpu.wait_idle();
                                let ctx_id = gpu.ctx_id;
                                let out_slice =
                                    core::slice::from_raw_parts_mut(dst.cpu_ptr.add(off), copy_bytes);
                                let _ = escape_transfer_from_host_3d(
                                    gpu.transport.as_mut(),
                                    ctx_id,
                                    src.host_res_id,
                                    VirtioGpuBox {
                                        x: sx,
                                        y: sy,
                                        z: sz + sslice,
                                        w,
                                        h,
                                        d,
                                    },
                                    0,
                                    slvl,
                                    row_stride,
                                    pl.SlicePitch,
                                    out_slice,
                                );
                            }
                        }
                    }
                }
            }
            RecordedCmd::ResourceCopy { dst_res, src_res } => {
                if dst_res.is_null() || src_res.is_null() {
                    continue;
                }
                let src = &**src_res;
                let dst = &**dst_res;
                if src.resource_type == D3D12DDI_RT_BUFFER {
                    let n = src.byte_size.min(dst.byte_size);
                    upload_cpu_buffer_range(gpu, *src_res, 0, n);
                    if src.host_res_id != 0 && dst.host_res_id != 0 && n > 0 {
                        gpu.encoder.resource_copy_region(
                            dst.host_res_id,
                            0,
                            0,
                            0,
                            0,
                            src.host_res_id,
                            0,
                            0,
                            0,
                            0,
                            n as u32,
                            1,
                            1,
                        );
                    }
                    if dst.is_cpu_visible {
                        dirty_readbacks.push((*dst_res, 0, n));
                    }
                } else if src.host_res_id != 0 && dst.host_res_id != 0 {
                    let mips = src.mip_levels.min(dst.mip_levels).max(1);
                    let slices = src.array_size.min(dst.array_size).max(1);
                    for l in 0..mips {
                        let w = (src.width >> l).max(1);
                        let h = (src.height >> l).max(1);
                        let d = (src.depth >> l).max(1).max(slices);
                        gpu.encoder.resource_copy_region(
                            dst.host_res_id,
                            l,
                            0,
                            0,
                            0,
                            src.host_res_id,
                            l,
                            0,
                            0,
                            0,
                            w,
                            h,
                            d,
                        );
                    }
                }
            }
            RecordedCmd::ResolveSubresource {
                dst_res,
                dst_subres,
                src_res,
                src_subres,
                format,
            } => {
                if dst_res.is_null() || src_res.is_null() {
                    continue;
                }
                let src = &**src_res;
                let dst = &**dst_res;
                if src.host_res_id != 0 && dst.host_res_id != 0 {
                    let (dlvl, dslice) = decompose_subresource(*dst_subres, dst.mip_levels);
                    let (slvl, sslice) = decompose_subresource(*src_subres, src.mip_levels);
                    let w = (dst.width >> dlvl).max(1);
                    let h = (dst.height >> dlvl).max(1);
                    let fmt = match DxgiFormat::from_u32(*format).to_pipe_format() {
                        PipeFormat::None => dst.pipe_format,
                        f => f,
                    };
                    gpu.encoder.blit(&VirglBlitInfo {
                        mask: 0x0f,
                        filter: PipeTexFilter::Nearest,
                        scissor_enable: false,
                        alpha_blend: false,
                        scissor: VirglScissor {
                            minx: 0,
                            miny: 0,
                            maxx: 0,
                            maxy: 0,
                        },
                        dst_res_handle: dst.host_res_id,
                        dst_level: dlvl,
                        dst_format: fmt,
                        dst_x: 0,
                        dst_y: 0,
                        dst_z: dslice,
                        dst_w: w,
                        dst_h: h,
                        dst_d: 1,
                        src_res_handle: src.host_res_id,
                        src_level: slvl,
                        src_format: src.pipe_format,
                        src_x: 0,
                        src_y: 0,
                        src_z: sslice,
                        src_w: w,
                        src_h: h,
                        src_d: 1,
                    });
                }
            }
            RecordedCmd::ResourceBarrier { has_uav } => {
                if *has_uav {
                    gpu.encoder.memory_barrier(0xFFFF_FFFF);
                }
            }
            RecordedCmd::BeginQuery {
                qh,
                query_type,
                index,
            } => {
                if !qh.is_null() {
                    let qh_mut = &mut **qh;
                    let idx = *index as usize;
                    if idx < qh_mut.values.len() {
                        qh_mut.values[idx] = match *query_type {
                            D3D12DDI_QUERY_TYPE_TIMESTAMP => query_monotonic_timestamp(),
                            _ => 0,
                        };
                    }
                }
            }
            RecordedCmd::EndQuery {
                qh,
                query_type,
                index,
            } => {
                if !qh.is_null() {
                    let qh_mut = &mut **qh;
                    let idx = *index as usize;
                    if idx < qh_mut.values.len() {
                        qh_mut.values[idx] = match *query_type {
                            D3D12DDI_QUERY_TYPE_TIMESTAMP => {
                                let _ = gpu.flush_virgl();
                                query_monotonic_timestamp()
                            }
                            D3D12DDI_QUERY_TYPE_OCCLUSION | D3D12DDI_QUERY_TYPE_BINARY_OCCLUSION => 1,
                            _ => 0,
                        };
                    }
                }
            }
            RecordedCmd::ResolveQueryData {
                qh,
                query_type,
                start,
                count,
                dst_res,
                dst_offset,
            } => {
                if dst_res.is_null() || *count == 0 {
                    continue;
                }
                let dst = &**dst_res;
                let elem_sz = if *query_type == D3D12DDI_QUERY_TYPE_PIPELINE_STATISTICS {
                    88usize
                } else {
                    8usize
                };
                let bytes = (*count as usize).saturating_mul(elem_sz);
                let off = (*dst_offset as usize).min(dst.byte_size as usize);
                let n = bytes.min((dst.byte_size as usize).saturating_sub(off));
                if n == 0 {
                    continue;
                }
                let mut payload = vec![0u8; n];
                if !qh.is_null() && elem_sz == 8 {
                    let qh_ref = &**qh;
                    for k in 0..(*count as usize) {
                        let slot = (*start as usize) + k;
                        let val = qh_ref.values.get(slot).copied().unwrap_or(0);
                        let pos = k * 8;
                        if pos + 8 <= payload.len() {
                            payload[pos..pos + 8].copy_from_slice(&val.to_le_bytes());
                        }
                    }
                }
                if dst.is_cpu_visible && !dst.cpu_ptr.is_null() {
                    core::ptr::copy_nonoverlapping(payload.as_ptr(), dst.cpu_ptr.add(off), n);
                } else if dst.host_res_id != 0 {
                    gpu.encoder.resource_inline_write(
                        dst.host_res_id,
                        0,
                        0,
                        n as u32,
                        0,
                        off as u32,
                        0,
                        0,
                        n as u32,
                        1,
                        1,
                        &payload,
                    );
                }
            }
        }
    }
}

pub(super) unsafe fn read_resource_bytes_for_replay(
    gpu: &mut D3D12GpuState,
    res_ptr: *mut D3D12Resource,
    offset: u64,
    out: &mut [u8],
) -> bool {
    if res_ptr.is_null() || out.is_empty() {
        return false;
    }
    let r = &*res_ptr;
    let off = (offset as usize).min(r.byte_size as usize);
    let avail = (r.byte_size as usize).saturating_sub(off);
    let n = out.len().min(avail);
    if n == 0 {
        return false;
    }
    if r.is_cpu_visible && !r.cpu_ptr.is_null() {
        core::ptr::copy_nonoverlapping(r.cpu_ptr.add(off), out.as_mut_ptr(), n);
        true
    } else if r.host_res_id != 0 && gpu.ctx_id != 0 {
        gpu.wait_idle();
        let ctx_id = gpu.ctx_id;
        escape_transfer_from_host_3d(
            gpu.transport.as_mut(),
            ctx_id,
            r.host_res_id,
            VirtioGpuBox {
                x: off as u32,
                y: 0,
                z: 0,
                w: n as u32,
                h: 1,
                d: 1,
            },
            0,
            0,
            n as u32,
            0,
            &mut out[..n],
        )
        .is_ok()
    } else {
        false
    }
}

pub(super) unsafe extern "system" fn d3d12_cq_execute_command_lists(
    h_queue: D3D12DDI_HCOMMANDQUEUE,
    count: UINT,
    pp_cmd_lists: *const D3D12DDI_HCOMMANDLIST,
) {
    let q_ptr = read_drv_ptr::<D3D12CommandQueue>(h_queue.pDrvPrivate);
    if q_ptr.is_null() || pp_cmd_lists.is_null() || count == 0 {
        return;
    }
    let q = &*q_ptr;
    if q.dev.is_null() {
        return;
    }
    let dev = &*q.dev;
    let mut submitted_ctx = 0u32;
    let mut submitted_fence = 0u64;
    if let Ok(mut gpu) = dev.gpu.lock() {
        let mut st = ReplayState::default();
        let mut dirty_readbacks: Vec<(*mut D3D12Resource, u64, u64)> = Vec::new();
        for i in 0..(count as usize) {
            let h_cl = *pp_cmd_lists.add(i);
            if let Some(cl) = get_cl(h_cl) {
                replay_command_list(&mut gpu, cl, &mut st, &mut dirty_readbacks);
            }
        }
        submitted_ctx = gpu.ctx_id;
        submitted_fence = gpu.flush_virgl().unwrap_or(0);
        // Defer CPU readback transfer until Fence signal / MapHeap so ExecuteCommandLists stays pipelined.
        for (res_ptr, off, len) in dirty_readbacks {
            gpu.queue_readback(res_ptr, off, len);
        }
    }
    dev.submit_kmt_with_fence(q.h_kmt_context, 0, submitted_ctx, submitted_fence);
}

pub(super) unsafe extern "system" fn d3d12_cq_update_tile_mappings(
    _h_queue: D3D12DDI_HCOMMANDQUEUE,
    _h_res: D3D12DDI_HRESOURCE,
    _num_regions: UINT,
    _coords: PVOID,
    _sizes: PVOID,
    _h_heap: D3D12DDI_HHEAP,
    _num_ranges: UINT,
    _flags: PVOID,
    _offsets: PVOID,
    _counts: PVOID,
    _map_flags: UINT,
) {
}

pub(super) unsafe extern "system" fn d3d12_cq_copy_tile_mappings(
    _h_queue: D3D12DDI_HCOMMANDQUEUE,
    _h_dst: D3D12DDI_HRESOURCE,
    _dst_coord: PVOID,
    _h_src: D3D12DDI_HRESOURCE,
    _src_coord: PVOID,
    _size: PVOID,
    _flags: UINT,
) {
}

pub(super) unsafe extern "system" fn d3d12_cq_signal_fence(
    h_queue: D3D12DDI_HCOMMANDQUEUE,
    p_op: *mut D3D12DDIARG_FENCE_OPERATION,
) {
    let q_ptr = read_drv_ptr::<D3D12CommandQueue>(h_queue.pDrvPrivate);
    if !q_ptr.is_null() {
        let q = &*q_ptr;
        if !q.dev.is_null() {
            let dev = &*q.dev;
            if let Ok(mut gpu) = dev.gpu.lock() {
                gpu.flush_pending_readbacks();
                gpu.wait_idle();
            }
            dev.submit_kmt_noop(q.h_kmt_context, 0);
        }
    }
    if !p_op.is_null() {
        let op = &mut *p_op;
        let f_ptr = read_drv_ptr::<D3D12Fence>(op.Fence.pDrvPrivate);
        if !f_ptr.is_null() {
            (*f_ptr).last_signaled = op.Value;
        }
        // Broadcast to physical adapter 0 so `d3d12core.dll` signals its dxgkrnl monitored fence.
        op.PhysicalAdapterMask = 1;
    }
}

pub(super) unsafe extern "system" fn d3d12_cq_wait_for_fence(
    h_queue: D3D12DDI_HCOMMANDQUEUE,
    p_op: *mut D3D12DDIARG_FENCE_OPERATION,
) {
    let q_ptr = read_drv_ptr::<D3D12CommandQueue>(h_queue.pDrvPrivate);
    if !q_ptr.is_null() {
        let q = &*q_ptr;
        if !q.dev.is_null() {
            let dev = &*q.dev;
            if let Ok(mut gpu) = dev.gpu.lock() {
                gpu.flush_pending_readbacks();
                gpu.wait_idle();
            }
        }
    }
    if !p_op.is_null() {
        (*p_op).PhysicalAdapterMask = 1;
    }
}

