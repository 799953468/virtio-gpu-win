//! D3D12 Device Core DDIs: pipeline states, shaders, root signatures, descriptor heaps, views, fences, queries, and queues.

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
use super::resource::*;
use super::cmdlist::*;
use super::dxgi::*;

// ---------------------------------------------------------------------------
// Device Core Functions (`D3D12DDI_DEVICE_FUNCS_CORE_0003`)
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_check_format_support(
    h_dev: D3D12DDI_HDEVICE,
    format: UINT,
    p_caps: *mut UINT,
) {
    if p_caps.is_null() {
        return;
    }
    let max_s = get_dev(h_dev).map(|d| d.host_max_samples).unwrap_or(4);
    *p_caps = compute_format_support_caps(format, true, true, max_s);
}

pub(super) unsafe extern "system" fn d3d12_check_msaa_levels(
    h_dev: D3D12DDI_HDEVICE,
    format: UINT,
    sample_count: UINT,
    flags: UINT,
    p_levels: *mut UINT,
) {
    if p_levels.is_null() {
        return;
    }
    let max_s = get_dev(h_dev).map(|d| d.host_max_samples).unwrap_or(4);
    *p_levels = compute_msaa_quality_levels(format, sample_count, flags, max_s);
}

pub(super) unsafe extern "system" fn d3d12_get_mip_packing(
    _h_dev: D3D12DDI_HDEVICE,
    _h_res: D3D12DDI_HRESOURCE,
    p_num_packed_mips: *mut UINT,
    p_num_tiles_for_packed_mips: *mut UINT,
) {
    if !p_num_packed_mips.is_null() {
        *p_num_packed_mips = 0;
    }
    if !p_num_tiles_for_packed_mips.is_null() {
        *p_num_tiles_for_packed_mips = 0;
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_element_layout_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATEELEMENTLAYOUT,
) -> SIZE_T {
    size_of::<*mut D3D12ElementLayout>()
}

pub(super) unsafe extern "system" fn d3d12_create_element_layout(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATEELEMENTLAYOUT,
    h_layout: D3D12DDI_HELEMENTLAYOUT,
) {
    if args.is_null() || h_layout.pDrvPrivate.is_null() {
        return;
    }
    let a = &*args;
    let mut elements = Vec::new();
    let mut virgl_elems = Vec::new();
    if !a.pVertexElements.is_null() && a.NumElements > 0 {
        let mut sorted: Vec<D3D12DDIARG_INPUT_ELEMENT_DESC> =
            core::slice::from_raw_parts(a.pVertexElements, a.NumElements as usize).to_vec();
        sorted.sort_by_key(|e| e.InputRegister);
        for el in &sorted {
            let pf = match DxgiFormat::from_u32(el.Format).to_pipe_format() {
                PipeFormat::None => PipeFormat::R32G32B32Float,
                f => f,
            };
            let divisor = if el.InputSlotClass == 1 {
                el.InstanceDataStepRate.max(1)
            } else {
                0
            };
            virgl_elems.push(VirglVertexElement {
                src_offset: el.AlignedByteOffset,
                instance_divisor: divisor,
                vertex_buffer_index: el.InputSlot,
                src_format: pf,
            });
        }
        elements = sorted;
    }
    let virgl_handle = if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            let h = gpu.alloc_obj();
            gpu.encoder.create_vertex_elements(h, &virgl_elems);
            h
        } else {
            0
        }
    } else {
        0
    };
    let obj = Box::new(D3D12ElementLayout {
        _elements: elements,
        virgl_handle,
    });
    *(h_layout.pDrvPrivate as *mut *mut D3D12ElementLayout) = Box::into_raw(obj);
}

pub(super) unsafe extern "system" fn d3d12_destroy_element_layout(
    h_dev: D3D12DDI_HDEVICE,
    h_layout: D3D12DDI_HELEMENTLAYOUT,
) {
    if h_layout.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_layout.pDrvPrivate as *mut *mut D3D12ElementLayout;
    if !(*slot).is_null() {
        let obj = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if obj.virgl_handle != 0 {
            if let Some(dev) = get_dev(h_dev) {
                if let Ok(mut gpu) = dev.gpu.lock() {
                    gpu.encoder
                        .destroy_object(VirglObjectType::VertexElements, obj.virgl_handle);
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_state_size(
    _h_dev: D3D12DDI_HDEVICE,
    _desc: PVOID,
) -> SIZE_T {
    size_of::<*mut D3D12StateObj>()
}

pub(super) unsafe extern "system" fn d3d12_create_blend_state(
    h_dev: D3D12DDI_HDEVICE,
    desc: *const D3D12DDI_BLEND_DESC,
    h_state: D3D12DDI_HBLENDSTATE,
) {
    if desc.is_null() || h_state.pDrvPrivate.is_null() {
        return;
    }
    let d = &*desc;
    let mut state = VirglBlendState {
        independent_blend_enable: d.IndependentBlendEnable != 0,
        logicop_enable: d.RenderTarget[0].LogicOpEnable != 0,
        dither: false,
        alpha_to_coverage: d.AlphaToCoverageEnable != 0,
        alpha_to_one: false,
        logicop_func: (d.RenderTarget[0].LogicOp & 0xf) as u8,
        rt: [VirglRtBlendState::default(); VIRGL_MAX_COLOR_BUFS],
    };
    for i in 0..VIRGL_MAX_COLOR_BUFS {
        let src = if d.IndependentBlendEnable != 0 {
            &d.RenderTarget[i]
        } else {
            &d.RenderTarget[0]
        };
        state.rt[i] = VirglRtBlendState {
            blend_enable: src.BlendEnable != 0,
            rgb_func: map_d3d12_blend_op(src.BlendOp),
            rgb_src_factor: map_d3d12_blend_factor(src.SrcBlend),
            rgb_dst_factor: map_d3d12_blend_factor(src.DestBlend),
            alpha_func: map_d3d12_blend_op(src.BlendOpAlpha),
            alpha_src_factor: map_d3d12_blend_factor(src.SrcBlendAlpha),
            alpha_dst_factor: map_d3d12_blend_factor(src.DestBlendAlpha),
            colormask: src.RenderTargetWriteMask & 0x0f,
        };
    }
    let virgl_handle = if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            let h = gpu.alloc_obj();
            gpu.encoder.create_blend(h, &state);
            h
        } else {
            1
        }
    } else {
        1
    };
    let obj = Box::new(D3D12StateObj {
        virgl_handle,
        obj_type: VirglObjectType::Blend,
    });
    *(h_state.pDrvPrivate as *mut *mut D3D12StateObj) = Box::into_raw(obj);
}

pub(super) unsafe extern "system" fn d3d12_create_depth_stencil_state(
    h_dev: D3D12DDI_HDEVICE,
    desc: *const D3D12DDI_DEPTH_STENCIL_DESC,
    h_state: D3D12DDI_HDEPTHSTENCILSTATE,
) {
    if desc.is_null() || h_state.pDrvPrivate.is_null() {
        return;
    }
    let d = &*desc;
    let state = VirglDsaState {
        depth_enabled: d.DepthEnable != 0,
        depth_writemask: d.DepthWriteMask != 0,
        depth_func: map_d3d12_compare_func(d.DepthFunc),
        alpha_enabled: false,
        alpha_func: PipeCompareFunc::Always,
        alpha_ref: 0.0,
        stencil_front: VirglStencilFace {
            enabled: d.StencilEnable != 0 && d.FrontEnable != 0,
            func: map_d3d12_compare_func(d.FrontFace.StencilFunc),
            fail_op: map_d3d12_stencil_op(d.FrontFace.StencilFailOp),
            zpass_op: map_d3d12_stencil_op(d.FrontFace.StencilPassOp),
            zfail_op: map_d3d12_stencil_op(d.FrontFace.StencilDepthFailOp),
            valuemask: d.StencilReadMask,
            writemask: d.StencilWriteMask,
        },
        stencil_back: VirglStencilFace {
            enabled: d.StencilEnable != 0 && d.BackEnable != 0,
            func: map_d3d12_compare_func(d.BackFace.StencilFunc),
            fail_op: map_d3d12_stencil_op(d.BackFace.StencilFailOp),
            zpass_op: map_d3d12_stencil_op(d.BackFace.StencilPassOp),
            zfail_op: map_d3d12_stencil_op(d.BackFace.StencilDepthFailOp),
            valuemask: d.StencilReadMask,
            writemask: d.StencilWriteMask,
        },
    };
    let virgl_handle = if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            let h = gpu.alloc_obj();
            gpu.encoder.create_dsa(h, &state);
            h
        } else {
            3
        }
    } else {
        3
    };
    let obj = Box::new(D3D12StateObj {
        virgl_handle,
        obj_type: VirglObjectType::Dsa,
    });
    *(h_state.pDrvPrivate as *mut *mut D3D12StateObj) = Box::into_raw(obj);
}

pub(super) unsafe extern "system" fn d3d12_create_rasterizer_state(
    h_dev: D3D12DDI_HDEVICE,
    desc: *const D3D12DDI_RASTERIZER_DESC,
    h_state: D3D12DDI_HRASTERIZERSTATE,
) {
    if desc.is_null() || h_state.pDrvPrivate.is_null() {
        return;
    }
    let d = &*desc;
    let fill = if d.FillMode == 2 {
        PipePolygonMode::Line
    } else {
        PipePolygonMode::Fill
    };
    let cull = match d.CullMode {
        2 => PipeCullFace::Front,
        3 => PipeCullFace::Back,
        _ => PipeCullFace::None,
    };
    let state = VirglRasterizerState {
        flatshade: false,
        depth_clip: d.DepthClipEnable != 0,
        clip_halfz: true,
        rasterizer_discard: false,
        cull_face: cull,
        fill_front: fill,
        fill_back: fill,
        scissor: true, // D3D12 always applies active scissor rects
        front_ccw: d.FrontCounterClockwise != 0,
        multisample: d.MultisampleEnable != 0,
        half_pixel_center: true,
        clip_plane_enable: 0,
        point_size: 1.0,
        line_width: 1.0,
        offset_units: d.DepthBias as f32,
        offset_scale: d.SlopeScaledDepthBias,
        offset_clamp: d.DepthBiasClamp,
    };
    let virgl_handle = if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            let h = gpu.alloc_obj();
            gpu.encoder.create_rasterizer(h, &state);
            h
        } else {
            2
        }
    } else {
        2
    };
    let obj = Box::new(D3D12StateObj {
        virgl_handle,
        obj_type: VirglObjectType::Rasterizer,
    });
    *(h_state.pDrvPrivate as *mut *mut D3D12StateObj) = Box::into_raw(obj);
}

pub(super) unsafe extern "system" fn d3d12_destroy_state_obj(h_dev: D3D12DDI_HDEVICE, h_obj: D3D12DDI_HBLENDSTATE) {
    if h_obj.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_obj.pDrvPrivate as *mut *mut D3D12StateObj;
    if !(*slot).is_null() {
        let obj = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if obj.virgl_handle >= 16 {
            if let Some(dev) = get_dev(h_dev) {
                if let Ok(mut gpu) = dev.gpu.lock() {
                    gpu.encoder.destroy_object(obj.obj_type, obj.virgl_handle);
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_shader_size(
    _h_dev: D3D12DDI_HDEVICE,
    _code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    _sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
) -> SIZE_T {
    size_of::<*mut D3D12Shader>()
}

pub(super) unsafe extern "system" fn d3d12_calc_private_gs_so_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_GEOMETRY_SHADER_WITH_STREAM_OUTPUT,
    _sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
) -> SIZE_T {
    size_of::<*mut D3D12Shader>()
}

pub(super) unsafe extern "system" fn d3d12_calc_private_tess_shader_size(
    _h_dev: D3D12DDI_HDEVICE,
    _code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    _sigs: *const D3D12DDIARG_TESSELLATION_IO_SIGNATURES,
) -> SIZE_T {
    size_of::<*mut D3D12Shader>()
}

pub(super) unsafe fn create_shader_common(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    stage: PipeShaderType,
    h_shader: D3D12DDI_HSHADER,
    input_sigs: *const D3D12DDIARG_SIGNATURE_ENTRY,
    num_input_sigs: UINT,
) {
    if h_shader.pDrvPrivate.is_null() {
        return;
    }
    let mut svs = Vec::new();
    if !input_sigs.is_null() && num_input_sigs > 0 {
        for i in 0..(num_input_sigs as usize) {
            let e = &*input_sigs.add(i);
            if e.SystemValue != 0 {
                svs.push((e.Register, e.SystemValue));
            }
        }
    }

    let mut virgl_handle = 0u32;
    let mut sampler_pairs = Vec::new();
    let mut cbv_bindings = Vec::new();
    let mut srv_bindings = Vec::new();
    let mut sampler_bindings = Vec::new();
    let mut uav_bindings = Vec::new();
    let mut cs_block_size = [1u32, 1, 1];

    if !code.is_null() {
        let len_dwords = (*code.add(1) as usize).min(4 * 1024 * 1024);
        if len_dwords >= 2 {
            let bytes = core::slice::from_raw_parts(code as *const u8, len_dwords * 4);
            if let Ok(tr) = translate_dxbc_to_tgsi_with_sigs(bytes, &svs) {
                sampler_pairs = tr.sampler_pairs;
                cbv_bindings = tr.cbv_bindings;
                srv_bindings = tr.srv_bindings;
                sampler_bindings = tr.sampler_bindings;
                uav_bindings = tr.uav_bindings;
                cs_block_size = tr.cs_block_size;
                if let Some(dev) = get_dev(h_dev) {
                    if let Ok(mut gpu) = dev.gpu.lock() {
                        let h = gpu.alloc_obj();
                        gpu.encoder.create_shader_with_local_mem(
                            h,
                            tr.stage,
                            &tr.tgsi_text,
                            tr.num_tokens,
                            tr.req_local_mem,
                        );
                        virgl_handle = h;
                    }
                }
            }
        }
    }

    let obj = Box::new(D3D12Shader {
        virgl_handle,
        stage,
        sampler_pairs,
        cbv_bindings,
        srv_bindings,
        sampler_bindings,
        uav_bindings,
        cs_block_size,
    });
    *(h_shader.pDrvPrivate as *mut *mut D3D12Shader) = Box::into_raw(obj);
}

pub(super) unsafe extern "system" fn d3d12_create_vertex_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
    _flags: UINT,
) {
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::Vertex, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_create_pixel_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
    _flags: UINT,
) {
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::Fragment, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_create_geometry_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
    _flags: UINT,
) {
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::Geometry, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_create_gs_so(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_GEOMETRY_SHADER_WITH_STREAM_OUTPUT,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_STAGE_IO_SIGNATURES,
    _flags: UINT,
) {
    let code = if args.is_null() {
        core::ptr::null()
    } else {
        (*args).pShaderCode
    };
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::Geometry, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_create_compute_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    _flags: UINT,
) {
    create_shader_common(
        h_dev,
        code,
        PipeShaderType::Compute,
        h_shader,
        core::ptr::null(),
        0,
    );
}

pub(super) unsafe extern "system" fn d3d12_create_hull_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_TESSELLATION_IO_SIGNATURES,
    _flags: UINT,
) {
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::TessCtrl, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_create_domain_shader(
    h_dev: D3D12DDI_HDEVICE,
    code: *const UINT,
    _h_rs: D3D12DDI_HROOTSIGNATURE,
    h_shader: D3D12DDI_HSHADER,
    sigs: *const D3D12DDIARG_TESSELLATION_IO_SIGNATURES,
    _flags: UINT,
) {
    let (inp, cnt) = if sigs.is_null() {
        (core::ptr::null(), 0)
    } else {
        ((*sigs).pInputSignature, (*sigs).NumInputSignatureEntries)
    };
    create_shader_common(h_dev, code, PipeShaderType::TessEval, h_shader, inp, cnt);
}

pub(super) unsafe extern "system" fn d3d12_destroy_shader(h_dev: D3D12DDI_HDEVICE, h_shader: D3D12DDI_HSHADER) {
    if h_shader.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_shader.pDrvPrivate as *mut *mut D3D12Shader;
    if !(*slot).is_null() {
        let obj = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if obj.virgl_handle != 0 {
            if let Some(dev) = get_dev(h_dev) {
                if let Ok(mut gpu) = dev.gpu.lock() {
                    gpu.encoder
                        .destroy_object(VirglObjectType::Shader, obj.virgl_handle);
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_command_queue_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATECOMMANDQUEUE_0001,
) -> SIZE_T {
    size_of::<*mut D3D12CommandQueue>()
}

pub(super) unsafe extern "system" fn d3d12_create_command_queue(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATECOMMANDQUEUE_0001,
) -> HRESULT {
    let Some(dev) = get_dev(h_dev) else {
        return E_INVALIDARG;
    };
    if args.is_null() || (*args).hDrvCommandQueue.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let mut h_kmt_context: HANDLE = core::ptr::null_mut();
    if !dev.um_callbacks.is_null() {
        if let Some(create_ctx_v) = (*dev.um_callbacks).pfnCreateContextVirtualCb {
            let mut ctx_v: D3DDDICB_CREATECONTEXTVIRTUAL = core::mem::zeroed();
            ctx_v.NodeOrdinal = 0;
            ctx_v.EngineAffinity = 1;
            if create_ctx_v(a.hRTCommandQueue, &mut ctx_v) == S_OK && !ctx_v.hContext.is_null() {
                h_kmt_context = ctx_v.hContext;
            }
        }
    }
    let q = Box::new(D3D12CommandQueue {
        dev: dev as *const D3D12Device,
        h_rt_queue: a.hRTCommandQueue,
        h_kmt_context,
        _queue_flags: a.QueueFlags,
    });
    *(a.hDrvCommandQueue.pDrvPrivate as *mut *mut D3D12CommandQueue) = Box::into_raw(q);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_command_queue(
    h_dev: D3D12DDI_HDEVICE,
    h_queue: D3D12DDI_HCOMMANDQUEUE,
) {
    if h_queue.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_queue.pDrvPrivate as *mut *mut D3D12CommandQueue;
    if !(*slot).is_null() {
        let q = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if !q.h_kmt_context.is_null() {
            if let Some(dev) = get_dev(h_dev) {
                if !dev.um_callbacks.is_null() && !(*dev.um_callbacks).pfnDestroyContextCb.is_null()
                {
                    let destroy_fn: unsafe extern "system" fn(
                        D3D12DDI_HRTCOMMANDQUEUE,
                        *const HANDLE,
                    ) -> HRESULT = core::mem::transmute((*dev.um_callbacks).pfnDestroyContextCb);
                    let _ = destroy_fn(q.h_rt_queue, &q.h_kmt_context);
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_command_allocator_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATECOMMANDALLOCATOR,
) -> SIZE_T {
    size_of::<*mut D3D12CommandAllocator>()
}

pub(super) unsafe extern "system" fn d3d12_create_command_allocator(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATECOMMANDALLOCATOR,
) -> HRESULT {
    if args.is_null() || (*args).hDrvCommandAllocator.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let obj = Box::new(D3D12CommandAllocator {
        _list_type: a.Type,
        _queue_flags: a.QueueFlags,
    });
    *(a.hDrvCommandAllocator.pDrvPrivate as *mut *mut D3D12CommandAllocator) = Box::into_raw(obj);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_command_allocator(
    _h_dev: D3D12DDI_HDEVICE,
    h_alloc: D3D12DDI_HCOMMANDALLOCATOR,
) {
    if h_alloc.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_alloc.pDrvPrivate as *mut *mut D3D12CommandAllocator;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

pub(super) unsafe extern "system" fn d3d12_reset_command_allocator(_h_alloc: D3D12DDI_HCOMMANDALLOCATOR) {}

pub(super) unsafe extern "system" fn d3d12_calc_private_pipeline_state_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_PIPELINE_STATE_0001,
) -> SIZE_T {
    size_of::<*mut D3D12PipelineState>()
}

#[inline]
pub(super) unsafe fn read_drv_ptr<T>(p: PVOID) -> *mut T {
    if p.is_null() {
        core::ptr::null_mut()
    } else {
        *(p as *const *mut T)
    }
}

pub(super) unsafe extern "system" fn d3d12_create_pipeline_state(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_PIPELINE_STATE_0001,
) -> HRESULT {
    if args.is_null() || (*args).hDrvPipelineState.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let blend_obj = read_drv_ptr::<D3D12StateObj>(a.hBlendState.pDrvPrivate);
    let rs_obj = read_drv_ptr::<D3D12StateObj>(a.hRasterizerState.pDrvPrivate);
    let dsa_obj = read_drv_ptr::<D3D12StateObj>(a.hDepthStencilState.pDrvPrivate);

    let pso = Box::new(D3D12PipelineState {
        vs: read_drv_ptr(a.hVertexShader.pDrvPrivate),
        ps: read_drv_ptr(a.hPixelShader.pDrvPrivate),
        gs: read_drv_ptr(a.hGeometryShader.pDrvPrivate),
        hs: read_drv_ptr(a.hHullShader.pDrvPrivate),
        ds: read_drv_ptr(a.hDomainShader.pDrvPrivate),
        cs: read_drv_ptr(a.hComputeShader.pDrvPrivate),
        root_sig: read_drv_ptr(a.hRootSignature.pDrvPrivate),
        blend_handle: if blend_obj.is_null() {
            1
        } else {
            (*blend_obj).virgl_handle
        },
        sample_mask: if a.SampleMask == 0 {
            0xFFFF_FFFF
        } else {
            a.SampleMask
        },
        rs_handle: if rs_obj.is_null() {
            2
        } else {
            (*rs_obj).virgl_handle
        },
        dsa_handle: if dsa_obj.is_null() {
            3
        } else {
            (*dsa_obj).virgl_handle
        },
        element_layout: read_drv_ptr(a.hElementLayout.pDrvPrivate),
    });
    *(a.hDrvPipelineState.pDrvPrivate as *mut *mut D3D12PipelineState) = Box::into_raw(pso);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_pipeline_state(
    _h_dev: D3D12DDI_HDEVICE,
    h_pso: D3D12DDI_HPIPELINESTATE,
) {
    if h_pso.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_pso.pDrvPrivate as *mut *mut D3D12PipelineState;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_command_list_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_COMMAND_LIST_0001,
) -> SIZE_T {
    size_of::<*mut D3D12CommandList>()
}

pub(super) unsafe extern "system" fn d3d12_create_command_list(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_COMMAND_LIST_0001,
) -> HRESULT {
    let Some(dev) = get_dev(h_dev) else {
        return E_INVALIDARG;
    };
    if args.is_null() || (*args).hDrvCommandList.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let cl = Box::new(D3D12CommandList {
        dev: dev as *const D3D12Device,
        _h_rt_cmdlist: a.hRTCommandList,
        cmds: Vec::with_capacity(64),
        closed: false,
    });
    *(a.hDrvCommandList.pDrvPrivate as *mut *mut D3D12CommandList) = Box::into_raw(cl);

    // Mandatory for `d3d12core.dll`: bind the command list to the DDI table filled in
    // `pfnFillDDITable(COMMAND_LIST_3D, ..., hRTTable)` or all command-list DDIs are stubbed.
    let h_rt_tbl = dev.adapter_shared.cmdlist_hrt_table.load(Ordering::Acquire);
    if h_rt_tbl != 0 && !dev.um_callbacks.is_null() {
        if let Some(set_tbl) = (*dev.um_callbacks).pfnSetCommandListDDITableCb {
            set_tbl(
                a.hRTCommandList,
                D3D12DDI_HRTTABLE {
                    handle: h_rt_tbl as PVOID,
                },
            );
        }
    }
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_command_list(
    _h_dev: D3D12DDI_HDEVICE,
    h_cl: D3D12DDI_HCOMMANDLIST,
) {
    if h_cl.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_cl.pDrvPrivate as *mut *mut D3D12CommandList;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_fence_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_FENCE,
) -> SIZE_T {
    size_of::<*mut D3D12Fence>()
}

pub(super) unsafe extern "system" fn d3d12_create_fence(
    _h_dev: D3D12DDI_HDEVICE,
    h_fence: D3D12DDI_HFENCE,
    _args: *const D3D12DDIARG_CREATE_FENCE,
) -> HRESULT {
    if h_fence.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let f = Box::new(D3D12Fence { last_signaled: 0 });
    *(h_fence.pDrvPrivate as *mut *mut D3D12Fence) = Box::into_raw(f);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_fence(
    _h_dev: D3D12DDI_HDEVICE,
    h_fence: D3D12DDI_HFENCE,
) {
    if h_fence.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_fence.pDrvPrivate as *mut *mut D3D12Fence;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

// ---------------------------------------------------------------------------
// Descriptor Heaps, Views, Root Signature, CopyDescriptors
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_calc_private_descriptor_heap_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_DESCRIPTOR_HEAP_0001,
) -> SIZE_T {
    size_of::<*mut D3D12DescriptorHeap>()
}

pub(super) unsafe extern "system" fn d3d12_create_descriptor_heap(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_DESCRIPTOR_HEAP_0001,
    h_heap: D3D12DDI_HDESCRIPTORHEAP,
) -> HRESULT {
    if args.is_null() || h_heap.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let count = (a.NumDescriptors as usize).max(1);
    let entries = vec![D3D12Descriptor::default(); count].into_boxed_slice();
    let heap = Box::new(D3D12DescriptorHeap {
        heap_type: a.Type,
        entries,
    });
    *(h_heap.pDrvPrivate as *mut *mut D3D12DescriptorHeap) = Box::into_raw(heap);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_descriptor_heap(
    h_dev: D3D12DDI_HDEVICE,
    h_heap: D3D12DDI_HDESCRIPTORHEAP,
) {
    if h_heap.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_heap.pDrvPrivate as *mut *mut D3D12DescriptorHeap;
    if !(*slot).is_null() {
        let heap = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                for d in heap.entries.iter() {
                    if d.virgl_handle >= 16 {
                        let ty = match d.kind {
                            x if x == DescriptorKind::Sampler as u32 => Some(VirglObjectType::SamplerState),
                            x if x == DescriptorKind::Rtv as u32 || x == DescriptorKind::Dsv as u32 => {
                                Some(VirglObjectType::Surface)
                            }
                            x if x == DescriptorKind::Srv as u32 => Some(VirglObjectType::SamplerView),
                            _ => None,
                        };
                        if let Some(ot) = ty {
                            gpu.encoder.destroy_object(ot, d.virgl_handle);
                        }
                    }
                }
            }
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_get_descriptor_size_in_bytes(
    _h_dev: D3D12DDI_HDEVICE,
    _heap_type: UINT,
) -> UINT {
    size_of::<D3D12Descriptor>() as UINT
}

pub(super) unsafe extern "system" fn d3d12_get_cpu_descriptor_handle_for_heap_start(
    _h_dev: D3D12DDI_HDEVICE,
    h_heap: D3D12DDI_HDESCRIPTORHEAP,
) -> D3D12DDI_CPU_DESCRIPTOR_HANDLE {
    let heap = read_drv_ptr::<D3D12DescriptorHeap>(h_heap.pDrvPrivate);
    if heap.is_null() {
        D3D12DDI_CPU_DESCRIPTOR_HANDLE { ptr: 0 }
    } else {
        D3D12DDI_CPU_DESCRIPTOR_HANDLE {
            ptr: (*heap).entries.as_ptr() as SIZE_T,
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_get_gpu_descriptor_handle_for_heap_start(
    _h_dev: D3D12DDI_HDEVICE,
    h_heap: D3D12DDI_HDESCRIPTORHEAP,
) -> D3D12DDI_GPU_DESCRIPTOR_HANDLE {
    let heap = read_drv_ptr::<D3D12DescriptorHeap>(h_heap.pDrvPrivate);
    if heap.is_null() {
        D3D12DDI_GPU_DESCRIPTOR_HANDLE { ptr: 0 }
    } else {
        D3D12DDI_GPU_DESCRIPTOR_HANDLE {
            ptr: (*heap).entries.as_ptr() as u64,
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_create_cbv(
    _h_dev: D3D12DDI_HDEVICE,
    desc: *const D3D12DDI_CONSTANT_BUFFER_VIEW_DESC,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    *out = if desc.is_null() {
        D3D12Descriptor::default()
    } else {
        let d = &*desc;
        D3D12Descriptor {
            kind: DescriptorKind::Cbv as u32,
            gpu_va_or_first_elem: d.BufferLocation,
            num_elems_or_size: d.SizeInBytes,
            ..D3D12Descriptor::default()
        }
    };
}

pub(super) unsafe extern "system" fn d3d12_create_srv(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_SHADER_RESOURCE_VIEW_0002,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    if args.is_null() {
        *out = D3D12Descriptor::default();
        return;
    }
    let a = &*args;
    let res = read_drv_ptr::<D3D12Resource>(a.hDrvResource.pDrvPrivate);
    let mut desc = D3D12Descriptor {
        kind: DescriptorKind::Srv as u32,
        format: a.Format,
        dim: a.ResourceDimension,
        res_ptr: res as u64,
        ..D3D12Descriptor::default()
    };
    match a.ResourceDimension {
        D3D12DDI_RD_BUFFER => {
            let b = a.u.Buffer;
            desc.gpu_va_or_first_elem = b.FirstElement;
            desc.num_elems_or_size = b.NumElements;
            desc.stride = b.StructureByteStride;
            desc.flags = b.Flags;
        }
        D3D12DDI_RD_TEXTURE1D => {
            let t = a.u.Tex1D;
            desc.mip_slice = t.MostDetailedMip;
            desc.mip_levels = t.MipLevels;
            desc.first_array_slice = t.FirstArraySlice;
            desc.array_size = t.ArraySize;
        }
        D3D12DDI_RD_TEXTURE3D => {
            let t = a.u.Tex3D;
            desc.mip_slice = t.MostDetailedMip;
            desc.mip_levels = t.MipLevels;
        }
        D3D12DDI_RD_TEXTURECUBE => {
            let t = a.u.TexCube;
            desc.mip_slice = t.MostDetailedMip;
            desc.mip_levels = t.MipLevels;
            desc.first_array_slice = t.First2DArrayFace;
            desc.array_size = t.NumCubes.saturating_mul(6).max(6);
        }
        _ => {
            let t = a.u.Tex2D;
            desc.mip_slice = t.MostDetailedMip;
            desc.mip_levels = t.MipLevels;
            desc.first_array_slice = t.FirstArraySlice;
            desc.array_size = t.ArraySize;
        }
    }
    if !res.is_null() && (*res).host_res_id != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                let r = &*res;
                let h = gpu.alloc_obj();
                let pf = match DxgiFormat::from_u32(a.Format).to_pipe_format() {
                    PipeFormat::None => r.pipe_format,
                    f => f,
                };
                if a.ResourceDimension == D3D12DDI_RD_BUFFER {
                    let elem_bytes = if desc.stride > 0 {
                        desc.stride
                    } else {
                        dxgi_format_surface_layout(a.Format, 1, 1).block_bytes.max(4)
                    };
                    let first_b = (desc.gpu_va_or_first_elem as u32).saturating_mul(elem_bytes);
                    let last_b = first_b
                        .saturating_add(desc.num_elems_or_size.max(1).saturating_mul(elem_bytes))
                        .saturating_sub(1);
                    let buf_pf = if desc.stride > 0 || (desc.flags & 1) != 0 {
                        PipeFormat::R32Uint
                    } else {
                        pf
                    };
                    gpu.encoder.create_buffer_sampler_view(
                        h,
                        r.host_res_id,
                        buf_pf,
                        first_b,
                        last_b,
                        [0, 1, 2, 3],
                    );
                } else {
                    let first_lvl = if r.nr_samples > 1 { 0 } else { desc.mip_slice };
                    let last_lvl = if r.nr_samples > 1 {
                        0
                    } else if desc.mip_levels == u32::MAX || desc.mip_levels == 0 {
                        r.mip_levels.saturating_sub(1)
                    } else {
                        first_lvl
                            .saturating_add(desc.mip_levels.saturating_sub(1))
                            .min(r.mip_levels.saturating_sub(1))
                    };
                    let first_l = desc.first_array_slice;
                    let last_l = first_l
                        .saturating_add(desc.array_size.max(1).saturating_sub(1))
                        .min(r.array_size.max(1).saturating_sub(1));
                    let swiz = [
                        (a.Shader4ComponentMapping & 7) as u8,
                        ((a.Shader4ComponentMapping >> 3) & 7) as u8,
                        ((a.Shader4ComponentMapping >> 6) & 7) as u8,
                        ((a.Shader4ComponentMapping >> 9) & 7) as u8,
                    ];
                    gpu.encoder.create_sampler_view_with_target(
                        h,
                        r.host_res_id,
                        r.target,
                        pf,
                        first_l as u16,
                        last_l as u16,
                        first_lvl as u8,
                        last_lvl as u8,
                        swiz,
                    );
                }
                desc.virgl_handle = h;
            }
        }
    }
    *out = desc;
}

pub(super) unsafe extern "system" fn d3d12_create_sampler(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_SAMPLER,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    if args.is_null() || (*args).pSamplerDesc.is_null() {
        *out = D3D12Descriptor::default();
        return;
    }
    let st = map_d3d12_sampler_desc(&*(*args).pSamplerDesc);
    let virgl_handle = if let Some(dev) = get_dev(h_dev) {
        if let Ok(mut gpu) = dev.gpu.lock() {
            let h = gpu.alloc_obj();
            gpu.encoder.create_sampler_state(h, &st);
            h
        } else {
            0
        }
    } else {
        0
    };
    *out = D3D12Descriptor {
        kind: DescriptorKind::Sampler as u32,
        virgl_handle,
        ..D3D12Descriptor::default()
    };
}

pub(super) unsafe extern "system" fn d3d12_create_uav(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_UNORDERED_ACCESS_VIEW_0002,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    if args.is_null() {
        *out = D3D12Descriptor::default();
        return;
    }
    let a = &*args;
    let res = read_drv_ptr::<D3D12Resource>(a.hDrvResource.pDrvPrivate);
    let mut desc = D3D12Descriptor {
        kind: DescriptorKind::Uav as u32,
        format: a.Format,
        dim: a.ResourceDimension,
        res_ptr: res as u64,
        ..D3D12Descriptor::default()
    };
    match a.ResourceDimension {
        D3D12DDI_RD_BUFFER => {
            let b = a.u.Buffer;
            desc.gpu_va_or_first_elem = b.FirstElement;
            desc.num_elems_or_size = b.NumElements;
            desc.stride = b.StructureByteStride;
            desc.flags = b.Flags;
        }
        D3D12DDI_RD_TEXTURE1D => {
            let t = a.u.Tex1D;
            desc.mip_slice = t.MipSlice;
            desc.first_array_slice = t.FirstArraySlice;
            desc.array_size = t.ArraySize;
        }
        D3D12DDI_RD_TEXTURE3D => {
            let t = a.u.Tex3D;
            desc.mip_slice = t.MipSlice;
            desc.first_array_slice = t.FirstW;
            desc.array_size = t.WSize;
        }
        _ => {
            let t = a.u.Tex2D;
            desc.mip_slice = t.MipSlice;
            desc.first_array_slice = t.FirstArraySlice;
            desc.array_size = t.ArraySize;
        }
    }
    *out = desc;
}

pub(super) unsafe extern "system" fn d3d12_create_rtv(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_RENDER_TARGET_VIEW_0002,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    if args.is_null() {
        *out = D3D12Descriptor::default();
        return;
    }
    let a = &*args;
    let res = read_drv_ptr::<D3D12Resource>(a.hDrvResource.pDrvPrivate);
    let (mip_slice, first_layer, array_size) = match a.ResourceDimension {
        D3D12DDI_RD_BUFFER => (0, 0, 1),
        D3D12DDI_RD_TEXTURE3D => {
            let t = a.u.Tex3D;
            (t.MipSlice, t.FirstW, t.WSize.max(1))
        }
        _ => {
            let t = a.u.Tex2D;
            (t.MipSlice, t.FirstArraySlice, t.ArraySize.max(1))
        }
    };
    let mut virgl_handle = 0u32;
    if !res.is_null() && (*res).host_res_id != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                let r = &*res;
                let h = gpu.alloc_obj();
                let pf = match DxgiFormat::from_u32(a.Format).to_pipe_format() {
                    PipeFormat::None => r.pipe_format,
                    f => f,
                };
                let last_layer = first_layer.saturating_add(array_size.saturating_sub(1));
                gpu.encoder
                    .create_surface(h, r.host_res_id, pf, mip_slice, first_layer as u16, last_layer as u16);
                virgl_handle = h;
            }
        }
    }
    *out = D3D12Descriptor {
        kind: DescriptorKind::Rtv as u32,
        format: a.Format,
        dim: a.ResourceDimension,
        virgl_handle,
        res_ptr: res as u64,
        mip_slice,
        first_array_slice: first_layer,
        array_size,
        ..D3D12Descriptor::default()
    };
}

pub(super) unsafe extern "system" fn d3d12_create_dsv(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_DEPTH_STENCIL_VIEW,
    dest: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
) {
    if dest.ptr == 0 {
        return;
    }
    let out = &mut *(dest.ptr as *mut D3D12Descriptor);
    if args.is_null() {
        *out = D3D12Descriptor::default();
        return;
    }
    let a = &*args;
    let res = read_drv_ptr::<D3D12Resource>(a.hDrvResource.pDrvPrivate);
    let mip_slice = a.Tex2D.MipSlice;
    let first_layer = a.Tex2D.FirstArraySlice;
    let array_size = a.Tex2D.ArraySize.max(1);
    let mut virgl_handle = 0u32;
    if !res.is_null() && (*res).host_res_id != 0 {
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                let r = &*res;
                let h = gpu.alloc_obj();
                let pf = match DxgiFormat::from_u32(a.Format).to_pipe_format() {
                    PipeFormat::None => r.pipe_format,
                    f => f,
                };
                let last_layer = first_layer.saturating_add(array_size.saturating_sub(1));
                gpu.encoder
                    .create_surface(h, r.host_res_id, pf, mip_slice, first_layer as u16, last_layer as u16);
                virgl_handle = h;
            }
        }
    }
    *out = D3D12Descriptor {
        kind: DescriptorKind::Dsv as u32,
        format: a.Format,
        dim: a.ResourceDimension,
        virgl_handle,
        res_ptr: res as u64,
        mip_slice,
        first_array_slice: first_layer,
        array_size,
        flags: a.Flags,
        ..D3D12Descriptor::default()
    };
}

pub(super) unsafe extern "system" fn d3d12_copy_descriptors(
    _h_dev: D3D12DDI_HDEVICE,
    num_dst_ranges: UINT,
    p_dst_starts: *const D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    p_dst_sizes: *const UINT,
    num_src_ranges: UINT,
    p_src_starts: *const D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    p_src_sizes: *const UINT,
    _heap_type: UINT,
) {
    if p_dst_starts.is_null() || p_src_starts.is_null() {
        return;
    }
    let mut di = 0usize;
    let mut doff = 0usize;
    let mut si = 0usize;
    let mut soff = 0usize;
    while di < num_dst_ranges as usize && si < num_src_ranges as usize {
        let dlen = if p_dst_sizes.is_null() {
            1usize
        } else {
            *p_dst_sizes.add(di) as usize
        };
        let slen = if p_src_sizes.is_null() {
            1usize
        } else {
            *p_src_sizes.add(si) as usize
        };
        if doff >= dlen {
            di += 1;
            doff = 0;
            continue;
        }
        if soff >= slen {
            si += 1;
            soff = 0;
            continue;
        }
        let n = (dlen - doff).min(slen - soff);
        let dbase = (*p_dst_starts.add(di)).ptr as *mut D3D12Descriptor;
        let sbase = (*p_src_starts.add(si)).ptr as *const D3D12Descriptor;
        if !dbase.is_null() && !sbase.is_null() && n > 0 {
            core::ptr::copy_nonoverlapping(sbase.add(soff), dbase.add(doff), n);
        }
        doff += n;
        soff += n;
    }
}

pub(super) unsafe extern "system" fn d3d12_copy_descriptors_simple(
    _h_dev: D3D12DDI_HDEVICE,
    num_descriptors: UINT,
    dst_start: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    src_start: D3D12DDI_CPU_DESCRIPTOR_HANDLE,
    _heap_type: UINT,
) {
    if num_descriptors == 0 || dst_start.ptr == 0 || src_start.ptr == 0 {
        return;
    }
    core::ptr::copy_nonoverlapping(
        src_start.ptr as *const D3D12Descriptor,
        dst_start.ptr as *mut D3D12Descriptor,
        num_descriptors as usize,
    );
}

pub(super) unsafe extern "system" fn d3d12_calc_private_root_signature_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_ROOT_SIGNATURE_0001,
) -> SIZE_T {
    size_of::<*mut D3D12RootSignature>()
}

pub(super) unsafe extern "system" fn d3d12_create_root_signature(
    h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_ROOT_SIGNATURE_0001,
    h_rs: D3D12DDI_HROOTSIGNATURE,
) -> HRESULT {
    if args.is_null() || (*args).pRootSignature.is_null() || h_rs.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let rs = &*(*args).pRootSignature;
    let mut params = Vec::with_capacity(rs.NumParameters as usize);
    if !rs.pRootParameters.is_null() {
        for i in 0..(rs.NumParameters as usize) {
            let p = &*rs.pRootParameters.add(i);
            let def = match p.ParameterType {
                D3D12DDI_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                    let tbl = p.u.DescriptorTable;
                    let mut ranges = Vec::with_capacity(tbl.NumDescriptorRanges as usize);
                    if !tbl.pDescriptorRanges.is_null() {
                        let mut cur_offset = 0u32;
                        for r in 0..(tbl.NumDescriptorRanges as usize) {
                            let mut rg = *tbl.pDescriptorRanges.add(r);
                            if rg.OffsetInDescriptorsFromTableStart
                                == D3D12DDI_DESCRIPTOR_RANGE_OFFSET_APPEND
                            {
                                rg.OffsetInDescriptorsFromTableStart = cur_offset;
                            }
                            cur_offset = rg
                                .OffsetInDescriptorsFromTableStart
                                .saturating_add(rg.NumDescriptors.min(4096));
                            ranges.push(rg);
                        }
                    }
                    RootParamDef::DescriptorTable {
                        ranges,
                        visibility: p.ShaderVisibility,
                    }
                }
                D3D12DDI_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                    let c = p.u.Constants;
                    RootParamDef::Constants {
                        shader_reg: c.ShaderRegister,
                        reg_space: c.RegisterSpace,
                        num_32bit_values: c.Num32BitValues,
                        visibility: p.ShaderVisibility,
                    }
                }
                D3D12DDI_ROOT_PARAMETER_TYPE_CBV => {
                    let d = p.u.Descriptor;
                    RootParamDef::Cbv {
                        shader_reg: d.ShaderRegister,
                        reg_space: d.RegisterSpace,
                        visibility: p.ShaderVisibility,
                    }
                }
                D3D12DDI_ROOT_PARAMETER_TYPE_SRV => {
                    let d = p.u.Descriptor;
                    RootParamDef::Srv {
                        shader_reg: d.ShaderRegister,
                        reg_space: d.RegisterSpace,
                        visibility: p.ShaderVisibility,
                    }
                }
                _ => {
                    let d = p.u.Descriptor;
                    RootParamDef::Uav {
                        shader_reg: d.ShaderRegister,
                        reg_space: d.RegisterSpace,
                        visibility: p.ShaderVisibility,
                    }
                }
            };
            params.push(def);
        }
    }

    let mut static_samplers = Vec::with_capacity(rs.NumStaticSamplers as usize);
    if !rs.pStaticSamplers.is_null() && rs.NumStaticSamplers > 0 {
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                for i in 0..(rs.NumStaticSamplers as usize) {
                    let s = &*rs.pStaticSamplers.add(i);
                    let border = match s.BorderColor {
                        1 | 3 => [0.0, 0.0, 0.0, 1.0],
                        2 | 4 => [1.0, 1.0, 1.0, 1.0],
                        _ => [0.0, 0.0, 0.0, 0.0],
                    };
                    let desc = D3D12DDI_SAMPLER_DESC {
                        Filter: s.Filter,
                        AddressU: s.AddressU,
                        AddressV: s.AddressV,
                        AddressW: s.AddressW,
                        MipLODBias: s.MipLODBias,
                        MaxAnisotropy: s.MaxAnisotropy,
                        ComparisonFunc: s.ComparisonFunc,
                        BorderColor: border,
                        MinLOD: s.MinLOD,
                        MaxLOD: s.MaxLOD,
                    };
                    let st = map_d3d12_sampler_desc(&desc);
                    let h = gpu.alloc_obj();
                    gpu.encoder.create_sampler_state(h, &st);
                    static_samplers.push(StaticSamplerDef {
                        shader_reg: s.ShaderRegister,
                        reg_space: s.RegisterSpace,
                        visibility: s.ShaderVisibility,
                        virgl_handle: h,
                    });
                }
            }
        }
    }

    let obj = Box::new(D3D12RootSignature {
        params,
        static_samplers,
    });
    *(h_rs.pDrvPrivate as *mut *mut D3D12RootSignature) = Box::into_raw(obj);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_root_signature(
    h_dev: D3D12DDI_HDEVICE,
    h_rs: D3D12DDI_HROOTSIGNATURE,
) {
    if h_rs.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_rs.pDrvPrivate as *mut *mut D3D12RootSignature;
    if !(*slot).is_null() {
        let rs = Box::from_raw(*slot);
        *slot = core::ptr::null_mut();
        if let Some(dev) = get_dev(h_dev) {
            if let Ok(mut gpu) = dev.gpu.lock() {
                for ss in &rs.static_samplers {
                    if ss.virgl_handle >= 16 {
                        gpu.encoder
                            .destroy_object(VirglObjectType::SamplerState, ss.virgl_handle);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Serialization, Query Heap, Command Signature, Misc Device Helpers
// ---------------------------------------------------------------------------

pub(super) unsafe extern "system" fn d3d12_serialize_object(
    _h_dev: D3D12DDI_HDEVICE,
    _ty: UINT,
    _h_obj: HANDLE,
    _blob_sz: *mut SIZE_T,
    _pp_blob: *mut *const UINT,
) -> HRESULT {
    E_NOTIMPL
}

pub(super) unsafe extern "system" fn d3d12_destroy_object_serialization(
    _h_dev: D3D12DDI_HDEVICE,
    _blob_sz: SIZE_T,
    _p_blob: *const UINT,
) {
}

pub(super) unsafe extern "system" fn d3d12_calc_private_deserialized_object_size(
    _h_dev: D3D12DDI_HDEVICE,
    _ty: UINT,
    _blob_sz: SIZE_T,
    _p_blob: *const UINT,
) -> SIZE_T {
    0
}

pub(super) unsafe extern "system" fn d3d12_create_deserialized_object(
    _h_dev: D3D12DDI_HDEVICE,
    _ty: UINT,
    _blob_sz: SIZE_T,
    _p_blob: *const UINT,
    _h_obj: PVOID,
    _h_rt_obj: PVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub(super) unsafe extern "system" fn d3d12_calc_private_query_heap_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_QUERY_HEAP_0001,
) -> SIZE_T {
    size_of::<*mut D3D12QueryHeap>()
}

pub(super) unsafe extern "system" fn d3d12_create_query_heap(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_QUERY_HEAP_0001,
    h_qh: D3D12DDI_HQUERYHEAP,
) -> HRESULT {
    if args.is_null() || h_qh.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let cnt = (a.Count as usize).clamp(1, 65536);
    let obj = Box::new(D3D12QueryHeap {
        query_type: a.Type,
        count: a.Count,
        values: vec![0u64; cnt],
    });
    *(h_qh.pDrvPrivate as *mut *mut D3D12QueryHeap) = Box::into_raw(obj);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_query_heap(
    _h_dev: D3D12DDI_HDEVICE,
    h_qh: D3D12DDI_HQUERYHEAP,
) {
    if h_qh.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_qh.pDrvPrivate as *mut *mut D3D12QueryHeap;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

pub(super) unsafe extern "system" fn d3d12_calc_private_command_signature_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_CREATE_COMMAND_SIGNATURE_0001,
) -> SIZE_T {
    size_of::<*mut D3D12CommandSignature>()
}

pub(super) unsafe extern "system" fn d3d12_create_command_signature(
    _h_dev: D3D12DDI_HDEVICE,
    args: *const D3D12DDIARG_CREATE_COMMAND_SIGNATURE_0001,
    h_cs: D3D12DDI_HCOMMANDSIGNATURE,
) -> HRESULT {
    if args.is_null() || h_cs.pDrvPrivate.is_null() {
        return E_INVALIDARG;
    }
    let a = &*args;
    let mut descs = Vec::new();
    if !a.pArgumentDescs.is_null() && a.NumArgumentDescs > 0 {
        descs = core::slice::from_raw_parts(a.pArgumentDescs, a.NumArgumentDescs as usize).to_vec();
    }
    let obj = Box::new(D3D12CommandSignature {
        byte_stride: a.ByteStride,
        args: descs,
    });
    *(h_cs.pDrvPrivate as *mut *mut D3D12CommandSignature) = Box::into_raw(obj);
    S_OK
}

pub(super) unsafe extern "system" fn d3d12_destroy_command_signature(
    _h_dev: D3D12DDI_HDEVICE,
    h_cs: D3D12DDI_HCOMMANDSIGNATURE,
) {
    if h_cs.pDrvPrivate.is_null() {
        return;
    }
    let slot = h_cs.pDrvPrivate as *mut *mut D3D12CommandSignature;
    if !(*slot).is_null() {
        drop(Box::from_raw(*slot));
        *slot = core::ptr::null_mut();
    }
}

pub(super) unsafe extern "system" fn d3d12_get_implicit_physical_adapter_mask(_h_dev: D3D12DDI_HDEVICE) -> UINT {
    1
}

pub(super) unsafe extern "system" fn d3d12_get_present_private_driver_data_size(
    _h_dev: D3D12DDI_HDEVICE,
    _args: *const D3D12DDIARG_PRESENT_0001,
) -> UINT {
    0
}

pub(super) unsafe extern "system" fn d3d12_query_node_map(
    _h_dev: D3D12DDI_HDEVICE,
    num_physical_adapters: UINT,
    p_map: *mut UINT,
) {
    if !p_map.is_null() {
        for i in 0..(num_physical_adapters as usize) {
            *p_map.add(i) = i as UINT;
        }
    }
}

pub(super) unsafe extern "system" fn d3d12_retrieve_shader_comment(
    _h_dev: D3D12DDI_HDEVICE,
    _h_pso: D3D12DDI_HPIPELINESTATE,
    p_buf: *mut u16,
    p_count: *mut SIZE_T,
) -> HRESULT {
    if !p_count.is_null() {
        *p_count = 1;
    }
    if !p_buf.is_null() {
        *p_buf = 0;
    }
    S_OK
}

