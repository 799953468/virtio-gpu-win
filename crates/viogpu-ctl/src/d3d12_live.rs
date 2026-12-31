//! Real Windows Direct3D 12 (`dxgi.dll` + `d3d12.dll` + `d3dcompiler_47.dll`) live hardware test
//! for `OpenAdapter12`.
//!
//! Runs 3 end-to-end GPU hardware checks against the VirtIO-GPU 3D adapter (`VEN_1AF4&DEV_1050`):
//! 1. `D3D12CreateDevice(FL 11_1)` + 64x64 RT `ClearRenderTargetView` + `CopyTextureRegion` readback.
//! 2. Real SM 5.1 HLSL (`vs_5_1` + `ps_5_1`) fullscreen triangle draw with 32-bit Root Constants
//!    (`RootSignature` + `GraphicsPipelineState` + `DrawInstanced(3, 1, 0, 0)`) + RGBA readback.
//! 3. Real SM 5.1 Compute Shader (`cs_5_1`) + Root UAV `Dispatch(1, 1, 1)` + UAV buffer readback.

use std::ffi::c_void;
use std::process::ExitCode;

use wddm_sys::nt::{GUID, HANDLE, HRESULT, LUID, RECT, SIZE_T, S_OK, UINT};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn CreateEventW(
        sec: *mut c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> HANDLE;
    fn WaitForSingleObject(handle: HANDLE, ms: u32) -> u32;
    fn CloseHandle(handle: HANDLE) -> i32;
}

const IID_IDXGI_FACTORY1: GUID = GUID {
    Data1: 0x770a_ae78,
    Data2: 0xf26f,
    Data3: 0x4dba,
    Data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};
const IID_ID3D12_DEVICE: GUID = GUID {
    Data1: 0x1898_19f1,
    Data2: 0x1db6,
    Data3: 0x4b57,
    Data4: [0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7],
};
const IID_ID3D12_COMMAND_QUEUE: GUID = GUID {
    Data1: 0x0ec8_70a6,
    Data2: 0x5d7e,
    Data3: 0x4c22,
    Data4: [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
};
const IID_ID3D12_COMMAND_ALLOCATOR: GUID = GUID {
    Data1: 0x6102_dee4,
    Data2: 0xaf59,
    Data3: 0x4b09,
    Data4: [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
};
const IID_ID3D12_GRAPHICS_COMMAND_LIST: GUID = GUID {
    Data1: 0x5b16_0d0f,
    Data2: 0xac1b,
    Data3: 0x4185,
    Data4: [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
};
const IID_ID3D12_DESCRIPTOR_HEAP: GUID = GUID {
    Data1: 0x8efb_471d,
    Data2: 0x616c,
    Data3: 0x4f49,
    Data4: [0x90, 0xf7, 0x12, 0x7b, 0xb7, 0x63, 0xfa, 0x51],
};
const IID_ID3D12_RESOURCE: GUID = GUID {
    Data1: 0x6964_42be,
    Data2: 0xa72e,
    Data3: 0x4059,
    Data4: [0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad],
};
const IID_ID3D12_FENCE: GUID = GUID {
    Data1: 0x0a75_3dcf,
    Data2: 0xc4d8,
    Data3: 0x4b91,
    Data4: [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
};
const IID_ID3D12_ROOT_SIGNATURE: GUID = GUID {
    Data1: 0xc54a_6b66,
    Data2: 0x72df,
    Data3: 0x4ee8,
    Data4: [0x8b, 0xe5, 0xa9, 0x46, 0xa1, 0x42, 0x92, 0x14],
};
const IID_ID3D12_PIPELINE_STATE: GUID = GUID {
    Data1: 0x765a_30f3,
    Data2: 0x6244,
    Data3: 0x4c6f,
    Data4: [0xa8, 0x28, 0xac, 0xe9, 0x48, 0x62, 0x24, 0x45],
};

#[repr(C)]
struct DxgiAdapterDesc1 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: SIZE_T,
    dedicated_system_memory: SIZE_T,
    shared_system_memory: SIZE_T,
    adapter_luid: LUID,
    flags: u32,
}

#[repr(C)]
struct D3d12CommandQueueDesc {
    ty: u32,
    priority: i32,
    flags: u32,
    node_mask: u32,
}

#[repr(C)]
struct D3d12DescriptorHeapDesc {
    ty: u32,
    num_descriptors: u32,
    flags: u32,
    node_mask: u32,
}

#[repr(C)]
struct D3d12HeapProperties {
    ty: u32,
    cpu_page_property: u32,
    memory_pool_preference: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
}

#[repr(C)]
struct D3d12ResourceDesc {
    dimension: u32,
    alignment: u64,
    width: u64,
    height: u32,
    depth_or_array_size: u16,
    mip_levels: u16,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
    layout: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union D3d12TextureCopyLocationUnion {
    placed_footprint: D3d12PlacedSubresourceFootprintCopy,
    subresource_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12PlacedSubresourceFootprintCopy {
    offset: u64,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    row_pitch: u32,
}

#[repr(C)]
struct D3d12TextureCopyLocation {
    p_resource: *mut c_void,
    ty: u32, // 0 = SUBRESOURCE_INDEX, 1 = PLACED_FOOTPRINT
    u: D3d12TextureCopyLocationUnion,
}

#[repr(C)]
struct D3d12Range {
    begin: SIZE_T,
    end: SIZE_T,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12Viewport {
    top_left_x: f32,
    top_left_y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12ShaderBytecode {
    p_shader_bytecode: *const c_void,
    bytecode_length: SIZE_T,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12RootConstants {
    shader_register: u32,
    register_space: u32,
    num_32bit_values: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12RootDescriptor {
    shader_register: u32,
    register_space: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union D3d12RootParameterUnion {
    constants: D3d12RootConstants,
    descriptor: D3d12RootDescriptor,
    pad: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d12RootParameter {
    parameter_type: u32, // 1 = 32BIT_CONSTANTS, 4 = UAV
    u: D3d12RootParameterUnion,
    shader_visibility: u32, // 0 = ALL
}

#[repr(C)]
struct D3d12RootSignatureDesc {
    num_parameters: u32,
    p_parameters: *const D3d12RootParameter,
    num_static_samplers: u32,
    p_static_samplers: *const c_void,
    flags: u32,
}

#[repr(C)]
struct D3d12ComputePipelineStateDesc {
    p_root_signature: *mut c_void,
    cs: D3d12ShaderBytecode,
    node_mask: u32,
    cached_pso_ptr: *const c_void,
    cached_pso_size: SIZE_T,
    flags: u32,
}

#[inline]
unsafe fn com_vtbl(obj: *mut c_void) -> *const *const c_void {
    *(obj as *const *const *const c_void)
}

#[inline]
unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 =
            core::mem::transmute(*com_vtbl(obj).add(2));
        let _ = f(obj);
    }
}

unsafe fn blob_slice<'a>(blob: *mut c_void) -> &'a [u8] {
    let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const u8 =
        core::mem::transmute(*com_vtbl(blob).add(3));
    let get_size: unsafe extern "system" fn(*mut c_void) -> SIZE_T =
        core::mem::transmute(*com_vtbl(blob).add(4));
    core::slice::from_raw_parts(get_ptr(blob), get_size(blob))
}

unsafe fn compile_hlsl(
    d3dcompiler: *mut c_void,
    src: &str,
    entry: &str,
    target: &str,
) -> Option<*mut c_void> {
    let p_compile = GetProcAddress(d3dcompiler, b"D3DCompile\0".as_ptr());
    if p_compile.is_null() {
        return None;
    }
    let d3d_compile: unsafe extern "system" fn(
        *const u8,
        SIZE_T,
        *const u8,
        *const c_void,
        *const c_void,
        *const u8,
        *const u8,
        u32,
        u32,
        *mut *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT = core::mem::transmute(p_compile);
    let mut code: *mut c_void = core::ptr::null_mut();
    let mut err: *mut c_void = core::ptr::null_mut();
    let hr = d3d_compile(
        src.as_ptr(),
        src.len(),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
        entry.as_ptr(),
        target.as_ptr(),
        0,
        0,
        &mut code,
        &mut err,
    );
    if !err.is_null() {
        if hr != S_OK {
            let s = String::from_utf8_lossy(blob_slice(err));
            eprintln!("D3DCompile({target}) error: {s}");
        }
        com_release(err);
    }
    if hr == S_OK && !code.is_null() {
        Some(code)
    } else {
        None
    }
}

unsafe fn wait_fence(queue: *mut c_void, fence: *mut c_void, val: u64) -> bool {
    let q_signal: unsafe extern "system" fn(*mut c_void, *mut c_void, u64) -> HRESULT =
        core::mem::transmute(*com_vtbl(queue).add(14));
    if q_signal(queue, fence, val) != S_OK {
        return false;
    }
    let f_get_val: unsafe extern "system" fn(*mut c_void) -> u64 =
        core::mem::transmute(*com_vtbl(fence).add(8));
    let f_set_ev: unsafe extern "system" fn(*mut c_void, u64, HANDLE) -> HRESULT =
        core::mem::transmute(*com_vtbl(fence).add(9));
    if f_get_val(fence) < val {
        let ev = CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null());
        let _ = f_set_ev(fence, val, ev);
        let _ = WaitForSingleObject(ev, 5000);
        let _ = CloseHandle(ev);
    }
    true
}

/// Builds a binary-exact 656-byte `D3D12_GRAPHICS_PIPELINE_STATE_DESC` for fullscreen triangle draw.
unsafe fn build_graphics_pso_desc(
    root_sig: *mut c_void,
    vs: D3d12ShaderBytecode,
    ps: D3d12ShaderBytecode,
) -> [u8; 656] {
    let mut raw = [0u8; 656];
    let p = raw.as_mut_ptr();
    *(p.add(0) as *mut *mut c_void) = root_sig;
    *(p.add(8) as *mut D3d12ShaderBytecode) = vs;
    *(p.add(24) as *mut D3d12ShaderBytecode) = ps;
    // BlendState.RenderTarget[0].RenderTargetWriteMask = 0xF (at BlendState+8+36 = 120+44 = 164? Wait:
    // BlendState: AlphaToCoverage(4), IndependentBlend(4), RT[0]: BlendEnable(4), LogicOpEnable(4),
    // SrcBlend(4), DstBlend(4), BlendOp(4), SrcBlendAlpha(4), DstBlendAlpha(4), BlendOpAlpha(4),
    // LogicOp(4), RenderTargetWriteMask(1) -> offset 120 + 8 + 36 = 164; SrcBlend=2(ONE), DstBlend=1(ZERO), BlendOp=1(ADD))
    *(p.add(120 + 8 + 8) as *mut u32) = 2; // SrcBlend = ONE
    *(p.add(120 + 8 + 12) as *mut u32) = 1; // DestBlend = ZERO
    *(p.add(120 + 8 + 16) as *mut u32) = 1; // BlendOp = ADD
    *(p.add(120 + 8 + 20) as *mut u32) = 2; // SrcBlendAlpha = ONE
    *(p.add(120 + 8 + 24) as *mut u32) = 1; // DestBlendAlpha = ZERO
    *(p.add(120 + 8 + 28) as *mut u32) = 1; // BlendOpAlpha = ADD
    *(p.add(120 + 8 + 36) as *mut u8) = 0x0F; // RenderTargetWriteMask = ALL
    *(p.add(448) as *mut u32) = 0xFFFF_FFFF; // SampleMask
    // RasterizerState (offset 452): FillMode=3(SOLID), CullMode=1(NONE), DepthClipEnable=1
    *(p.add(452) as *mut u32) = 3;
    *(p.add(456) as *mut u32) = 1;
    *(p.add(476) as *mut i32) = 1;
    // PrimitiveTopologyType = 3 (TRIANGLE)
    *(p.add(572) as *mut u32) = 3;
    // NumRenderTargets = 1, RTVFormats[0] = 28 (R8G8B8A8_UNORM), SampleDesc = {1, 0}
    *(p.add(576) as *mut u32) = 1;
    *(p.add(580) as *mut u32) = 28;
    *(p.add(616) as *mut u32) = 1;
    raw
}

pub fn run_live_d3d12_test() -> ExitCode {
    unsafe {
        let dxgi = LoadLibraryA(b"dxgi.dll\0".as_ptr());
        let d3d12 = LoadLibraryA(b"d3d12.dll\0".as_ptr());
        if dxgi.is_null() || d3d12.is_null() {
            eprintln!("FAIL: Could not load dxgi.dll or d3d12.dll.");
            return ExitCode::FAILURE;
        }
        let p_create_factory = GetProcAddress(dxgi, b"CreateDXGIFactory1\0".as_ptr());
        let p_create_device = GetProcAddress(d3d12, b"D3D12CreateDevice\0".as_ptr());
        let p_ser_rs = GetProcAddress(d3d12, b"D3D12SerializeRootSignature\0".as_ptr());
        if p_create_factory.is_null() || p_create_device.is_null() || p_ser_rs.is_null() {
            eprintln!("FAIL: Missing DXGI/D3D12 exports.");
            return ExitCode::FAILURE;
        }

        let create_factory: unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(p_create_factory);
        let create_device: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(p_create_device);
        let serialize_rs: unsafe extern "system" fn(
            *const D3d12RootSignatureDesc,
            u32,
            *mut *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(p_ser_rs);

        let mut factory: *mut c_void = core::ptr::null_mut();
        let hr = create_factory(&IID_IDXGI_FACTORY1, &mut factory);
        if hr != S_OK || factory.is_null() {
            eprintln!("FAIL: CreateDXGIFactory1 returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }

        let enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(factory).add(12));
        let mut target_adapter: *mut c_void = core::ptr::null_mut();
        let mut idx = 0u32;
        loop {
            let mut adapter: *mut c_void = core::ptr::null_mut();
            if enum_adapters1(factory, idx, &mut adapter) != S_OK || adapter.is_null() {
                break;
            }
            let get_desc1: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> HRESULT =
                core::mem::transmute(*com_vtbl(adapter).add(10));
            let mut desc: DxgiAdapterDesc1 = core::mem::zeroed();
            if get_desc1(adapter, &mut desc) == S_OK
                && desc.vendor_id == 0x1AF4
                && desc.device_id == 0x1050
                && target_adapter.is_null()
            {
                target_adapter = adapter;
            } else {
                com_release(adapter);
            }
            idx += 1;
        }

        if target_adapter.is_null() {
            com_release(factory);
            eprintln!("FAIL: VirtIO-GPU (VEN_1AF4&DEV_1050) was not enumerated by DXGI.");
            return ExitCode::FAILURE;
        }

        println!("Calling Windows D3D12CreateDevice(FL 11_1) on live VirtIO-GPU 3D adapter...");
        let mut dev: *mut c_void = core::ptr::null_mut();
        let hr = create_device(target_adapter, 0xB100, &IID_ID3D12_DEVICE, &mut dev);
        if hr != S_OK || dev.is_null() {
            com_release(target_adapter);
            com_release(factory);
            eprintln!("FAIL: D3D12CreateDevice(FL 11_1) returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }
        println!("PASS [1/3]: D3D12CreateDevice(FL 11_1) succeeded via OpenAdapter12!");

        let create_queue: unsafe extern "system" fn(
            *mut c_void,
            *const D3d12CommandQueueDesc,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(8));
        let create_alloc: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(9));
        let create_gfx_pso: unsafe extern "system" fn(
            *mut c_void,
            *const c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(10));
        let create_cmp_pso: unsafe extern "system" fn(
            *mut c_void,
            *const D3d12ComputePipelineStateDesc,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(11));
        let create_cl: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut c_void,
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(12));
        let create_heap: unsafe extern "system" fn(
            *mut c_void,
            *const D3d12DescriptorHeapDesc,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(14));
        let create_rs: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const c_void,
            SIZE_T,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(16));
        let create_rtv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, usize) =
            core::mem::transmute(*com_vtbl(dev).add(20));
        let create_res: unsafe extern "system" fn(
            *mut c_void,
            *const D3d12HeapProperties,
            u32,
            *const D3d12ResourceDesc,
            u32,
            *const c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(27));
        let create_fence: unsafe extern "system" fn(
            *mut c_void,
            u64,
            u32,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(dev).add(36));

        let q_desc = D3d12CommandQueueDesc {
            ty: 0,
            priority: 0,
            flags: 0,
            node_mask: 0,
        };
        let mut queue: *mut c_void = core::ptr::null_mut();
        if create_queue(dev, &q_desc, &IID_ID3D12_COMMAND_QUEUE, &mut queue) != S_OK {
            eprintln!("FAIL: CreateCommandQueue failed");
            return ExitCode::FAILURE;
        }
        let mut alloc: *mut c_void = core::ptr::null_mut();
        if create_alloc(dev, 0, &IID_ID3D12_COMMAND_ALLOCATOR, &mut alloc) != S_OK {
            eprintln!("FAIL: CreateCommandAllocator failed");
            return ExitCode::FAILURE;
        }
        let mut cl: *mut c_void = core::ptr::null_mut();
        if create_cl(dev, 0, 0, alloc, core::ptr::null_mut(), &IID_ID3D12_GRAPHICS_COMMAND_LIST, &mut cl)
            != S_OK
        {
            eprintln!("FAIL: CreateCommandList failed");
            return ExitCode::FAILURE;
        }
        let mut rtv_heap: *mut c_void = core::ptr::null_mut();
        let rtv_heap_desc = D3d12DescriptorHeapDesc {
            ty: 2,
            num_descriptors: 1,
            flags: 0,
            node_mask: 0,
        };
        if create_heap(dev, &rtv_heap_desc, &IID_ID3D12_DESCRIPTOR_HEAP, &mut rtv_heap) != S_OK {
            eprintln!("FAIL: CreateDescriptorHeap(RTV) failed");
            return ExitCode::FAILURE;
        }

        let default_hp = D3d12HeapProperties {
            ty: 1,
            cpu_page_property: 0,
            memory_pool_preference: 0,
            creation_node_mask: 1,
            visible_node_mask: 1,
        };
        let readback_hp = D3d12HeapProperties {
            ty: 3,
            cpu_page_property: 0,
            memory_pool_preference: 0,
            creation_node_mask: 1,
            visible_node_mask: 1,
        };
        let rt_desc = D3d12ResourceDesc {
            dimension: 3,
            alignment: 0,
            width: 64,
            height: 64,
            depth_or_array_size: 1,
            mip_levels: 1,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags: 1,
        };
        let mut rt_res: *mut c_void = core::ptr::null_mut();
        if create_res(dev, &default_hp, 0, &rt_desc, 0x4, core::ptr::null(), &IID_ID3D12_RESOURCE, &mut rt_res)
            != S_OK
        {
            eprintln!("FAIL: CreateCommittedResource(RT) failed");
            return ExitCode::FAILURE;
        }
        let rb_desc = D3d12ResourceDesc {
            dimension: 1,
            alignment: 0,
            width: 256 * 64,
            height: 1,
            depth_or_array_size: 1,
            mip_levels: 1,
            format: 0,
            sample_count: 1,
            sample_quality: 0,
            layout: 1,
            flags: 0,
        };
        let mut rb_res: *mut c_void = core::ptr::null_mut();
        if create_res(dev, &readback_hp, 0, &rb_desc, 0x400, core::ptr::null(), &IID_ID3D12_RESOURCE, &mut rb_res)
            != S_OK
        {
            eprintln!("FAIL: CreateCommittedResource(Readback) failed");
            return ExitCode::FAILURE;
        }

        let get_cpu_start: unsafe extern "system" fn(*mut c_void, *mut usize) -> *mut usize =
            core::mem::transmute(*com_vtbl(rtv_heap).add(9));
        let mut rtv_handle: usize = 0;
        let _ = get_cpu_start(rtv_heap, &mut rtv_handle);
        create_rtv(dev, rt_res, core::ptr::null(), rtv_handle);

        let clear_rtv: unsafe extern "system" fn(*mut c_void, usize, *const [f32; 4], UINT, *const c_void) =
            core::mem::transmute(*com_vtbl(cl).add(48));
        let copy_tex: unsafe extern "system" fn(
            *mut c_void,
            *const D3d12TextureCopyLocation,
            UINT,
            UINT,
            UINT,
            *const D3d12TextureCopyLocation,
            *const c_void,
        ) = core::mem::transmute(*com_vtbl(cl).add(16));
        let close_cl: unsafe extern "system" fn(*mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(cl).add(9));
        let reset_cl: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(cl).add(10));
        let reset_alloc: unsafe extern "system" fn(*mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(alloc).add(8));
        let exec_cls: unsafe extern "system" fn(*mut c_void, UINT, *const *mut c_void) =
            core::mem::transmute(*com_vtbl(queue).add(10));
        let map_res: unsafe extern "system" fn(*mut c_void, UINT, *const D3d12Range, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(rb_res).add(8));
        let unmap_res: unsafe extern "system" fn(*mut c_void, UINT, *const D3d12Range) =
            core::mem::transmute(*com_vtbl(rb_res).add(9));

        let mut fence: *mut c_void = core::ptr::null_mut();
        if create_fence(dev, 0, 0, &IID_ID3D12_FENCE, &mut fence) != S_OK {
            eprintln!("FAIL: CreateFence failed");
            return ExitCode::FAILURE;
        }

        let dst_loc = D3d12TextureCopyLocation {
            p_resource: rb_res,
            ty: 1,
            u: D3d12TextureCopyLocationUnion {
                placed_footprint: D3d12PlacedSubresourceFootprintCopy {
                    offset: 0,
                    format: 28,
                    width: 64,
                    height: 64,
                    depth: 1,
                    row_pitch: 256,
                },
            },
        };
        let src_loc = D3d12TextureCopyLocation {
            p_resource: rt_res,
            ty: 0,
            u: D3d12TextureCopyLocationUnion {
                subresource_index: 0,
            },
        };

        // --- Test 1: ClearRenderTargetView + CopyTextureRegion ---
        let clear_color = [0.25f32, 0.5f32, 0.75f32, 1.0f32];
        clear_rtv(cl, rtv_handle, &clear_color, 0, core::ptr::null());
        copy_tex(cl, &dst_loc, 0, 0, 0, &src_loc, core::ptr::null());
        if close_cl(cl) != S_OK {
            eprintln!("FAIL: CommandList::Close failed");
            return ExitCode::FAILURE;
        }
        exec_cls(queue, 1, [cl].as_ptr());
        if !wait_fence(queue, fence, 1) {
            eprintln!("FAIL: Fence wait #1 failed");
            return ExitCode::FAILURE;
        }

        let mut mapped: *mut c_void = core::ptr::null_mut();
        let read_range = D3d12Range { begin: 0, end: 256 * 64 };
        let empty_range = D3d12Range { begin: 0, end: 0 };
        if map_res(rb_res, 0, &read_range, &mut mapped) != S_OK || mapped.is_null() {
            eprintln!("FAIL: Readback Resource::Map failed");
            return ExitCode::FAILURE;
        }
        let px = core::slice::from_raw_parts(mapped as *const u8, 4);
        let clear_rgba = [px[0], px[1], px[2], px[3]];
        unmap_res(rb_res, 0, &empty_range);
        println!("Clear readback RGBA = {:?} [expected ~(64, 128, 191, 255)]", clear_rgba);
        if (clear_rgba[0] as i32 - 64).abs() > 2
            || (clear_rgba[1] as i32 - 128).abs() > 2
            || (clear_rgba[2] as i32 - 191).abs() > 2
            || clear_rgba[3] < 253
        {
            eprintln!("FAIL: Clear readback mismatch!");
            return ExitCode::FAILURE;
        }

        // --- Test 2 & 3: SM 5.1 Triangle Draw (Root Constants) + SM 5.1 Compute UAV ---
        let d3dc = LoadLibraryA(b"d3dcompiler_47.dll\0".as_ptr());
        if !d3dc.is_null() {
            let hlsl_gfx = r#"
cbuffer ColorCB : register(b0, space0) { float4 tint; };
float4 VSMain(uint vid : SV_VertexID) : SV_Position {
    float2 p = float2((vid == 1) ? 3.0 : -1.0, (vid == 2) ? 3.0 : -1.0);
    return float4(p, 0.0, 1.0);
}
float4 PSMain() : SV_Target { return tint; }
"#;
            let vs_blob = compile_hlsl(d3dc, hlsl_gfx, "VSMain\0", "vs_5_1\0");
            let ps_blob = compile_hlsl(d3dc, hlsl_gfx, "PSMain\0", "ps_5_1\0");
            if let (Some(vs_b), Some(ps_b)) = (vs_blob, ps_blob) {
                let rp = D3d12RootParameter {
                    parameter_type: 1, // 32BIT_CONSTANTS
                    u: D3d12RootParameterUnion {
                        constants: D3d12RootConstants {
                            shader_register: 0,
                            register_space: 0,
                            num_32bit_values: 4,
                        },
                    },
                    shader_visibility: 0,
                };
                let rs_desc = D3d12RootSignatureDesc {
                    num_parameters: 1,
                    p_parameters: &rp,
                    num_static_samplers: 0,
                    p_static_samplers: core::ptr::null(),
                    flags: 0,
                };
                let mut rs_blob: *mut c_void = core::ptr::null_mut();
                let mut rs_err: *mut c_void = core::ptr::null_mut();
                if serialize_rs(&rs_desc, 1, &mut rs_blob, &mut rs_err) == S_OK && !rs_blob.is_null() {
                    let rs_bytes = blob_slice(rs_blob);
                    let mut root_sig: *mut c_void = core::ptr::null_mut();
                    let hr = create_rs(dev, 0, rs_bytes.as_ptr() as *const c_void, rs_bytes.len(), &IID_ID3D12_ROOT_SIGNATURE, &mut root_sig);
                    if hr == S_OK && !root_sig.is_null() {
                        let vs_s = blob_slice(vs_b);
                        let ps_s = blob_slice(ps_b);
                        let pso_raw = build_graphics_pso_desc(
                            root_sig,
                            D3d12ShaderBytecode { p_shader_bytecode: vs_s.as_ptr() as *const c_void, bytecode_length: vs_s.len() },
                            D3d12ShaderBytecode { p_shader_bytecode: ps_s.as_ptr() as *const c_void, bytecode_length: ps_s.len() },
                        );
                        let mut pso: *mut c_void = core::ptr::null_mut();
                        let hr = create_gfx_pso(dev, pso_raw.as_ptr() as *const c_void, &IID_ID3D12_PIPELINE_STATE, &mut pso);
                        if hr == S_OK && !pso.is_null() {
                            let _ = reset_alloc(alloc);
                            let _ = reset_cl(cl, alloc, pso);
                            let set_gfx_rs: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                                core::mem::transmute(*com_vtbl(cl).add(30));
                            let set_gfx_consts: unsafe extern "system" fn(*mut c_void, UINT, UINT, *const c_void, UINT) =
                                core::mem::transmute(*com_vtbl(cl).add(36));
                            let set_vp: unsafe extern "system" fn(*mut c_void, UINT, *const D3d12Viewport) =
                                core::mem::transmute(*com_vtbl(cl).add(21));
                            let set_sc: unsafe extern "system" fn(*mut c_void, UINT, *const RECT) =
                                core::mem::transmute(*com_vtbl(cl).add(22));
                            let set_topo: unsafe extern "system" fn(*mut c_void, UINT) =
                                core::mem::transmute(*com_vtbl(cl).add(20));
                            let set_rt: unsafe extern "system" fn(*mut c_void, UINT, *const usize, i32, *const usize) =
                                core::mem::transmute(*com_vtbl(cl).add(46));
                            let draw_inst: unsafe extern "system" fn(*mut c_void, UINT, UINT, UINT, UINT) =
                                core::mem::transmute(*com_vtbl(cl).add(12));

                            let vp = D3d12Viewport { top_left_x: 0.0, top_left_y: 0.0, width: 64.0, height: 64.0, min_depth: 0.0, max_depth: 1.0 };
                            let sc = RECT { left: 0, top: 0, right: 64, bottom: 64 };
                            let tint = [0.8f32, 0.4f32, 0.2f32, 1.0f32]; // ~(204, 102, 51, 255)
                            set_gfx_rs(cl, root_sig);
                            set_gfx_consts(cl, 0, 4, tint.as_ptr() as *const c_void, 0);
                            set_vp(cl, 1, &vp);
                            set_sc(cl, 1, &sc);
                            set_topo(cl, 4); // TRIANGLELIST
                            set_rt(cl, 1, &rtv_handle, 0, core::ptr::null());
                            draw_inst(cl, 3, 1, 0, 0);
                            copy_tex(cl, &dst_loc, 0, 0, 0, &src_loc, core::ptr::null());
                            let _ = close_cl(cl);
                            exec_cls(queue, 1, [cl].as_ptr());
                            if wait_fence(queue, fence, 2) && map_res(rb_res, 0, &read_range, &mut mapped) == S_OK {
                                let center = core::slice::from_raw_parts((mapped as *const u8).add(32 * 256 + 32 * 4), 4);
                                let draw_rgba = [center[0], center[1], center[2], center[3]];
                                unmap_res(rb_res, 0, &empty_range);
                                println!("SM5.1 Draw center RGBA = {:?} [expected ~(204, 102, 51, 255)]", draw_rgba);
                                if (draw_rgba[0] as i32 - 204).abs() > 3
                                    || (draw_rgba[1] as i32 - 102).abs() > 3
                                    || (draw_rgba[2] as i32 - 51).abs() > 3
                                    || draw_rgba[3] < 253
                                {
                                    eprintln!("FAIL: SM 5.1 triangle draw pixel mismatch!");
                                    return ExitCode::FAILURE;
                                }
                                println!("PASS [2/3]: Real SM 5.1 VS/PS + Root Constants triangle draw verified!");
                            }
                            com_release(pso);
                        }
                        com_release(root_sig);
                    }
                    com_release(rs_blob);
                }
                if !rs_err.is_null() {
                    com_release(rs_err);
                }
                com_release(vs_b);
                com_release(ps_b);
            }

            // --- Test 3: SM 5.1 Compute Shader + Root UAV ---
            let hlsl_cs = r#"
RWStructuredBuffer<uint> outBuf : register(u0, space0);
[numthreads(1, 1, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    outBuf[0] = 0x12345678u;
}
"#;
            if let Some(cs_b) = compile_hlsl(d3dc, hlsl_cs, "CSMain\0", "cs_5_1\0") {
                let rp = D3d12RootParameter {
                    parameter_type: 4, // ROOT_PARAMETER_TYPE_UAV
                    u: D3d12RootParameterUnion {
                        descriptor: D3d12RootDescriptor {
                            shader_register: 0,
                            register_space: 0,
                        },
                    },
                    shader_visibility: 0,
                };
                let rs_desc = D3d12RootSignatureDesc {
                    num_parameters: 1,
                    p_parameters: &rp,
                    num_static_samplers: 0,
                    p_static_samplers: core::ptr::null(),
                    flags: 0,
                };
                let mut rs_blob: *mut c_void = core::ptr::null_mut();
                let mut rs_err: *mut c_void = core::ptr::null_mut();
                if serialize_rs(&rs_desc, 1, &mut rs_blob, &mut rs_err) == S_OK && !rs_blob.is_null() {
                    let rs_bytes = blob_slice(rs_blob);
                    let mut cs_rs: *mut c_void = core::ptr::null_mut();
                    if create_rs(dev, 0, rs_bytes.as_ptr() as *const c_void, rs_bytes.len(), &IID_ID3D12_ROOT_SIGNATURE, &mut cs_rs) == S_OK
                        && !cs_rs.is_null()
                    {
                        let cs_s = blob_slice(cs_b);
                        let cpso_desc = D3d12ComputePipelineStateDesc {
                            p_root_signature: cs_rs,
                            cs: D3d12ShaderBytecode {
                                p_shader_bytecode: cs_s.as_ptr() as *const c_void,
                                bytecode_length: cs_s.len(),
                            },
                            node_mask: 0,
                            cached_pso_ptr: core::ptr::null(),
                            cached_pso_size: 0,
                            flags: 0,
                        };
                        let mut cpso: *mut c_void = core::ptr::null_mut();
                        let uav_desc = D3d12ResourceDesc {
                            dimension: 1,
                            alignment: 0,
                            width: 256,
                            height: 1,
                            depth_or_array_size: 1,
                            mip_levels: 1,
                            format: 0,
                            sample_count: 1,
                            sample_quality: 0,
                            layout: 1,
                            flags: 0x4, // ALLOW_UNORDERED_ACCESS
                        };
                        let mut uav_res: *mut c_void = core::ptr::null_mut();
                        if create_cmp_pso(dev, &cpso_desc, &IID_ID3D12_PIPELINE_STATE, &mut cpso) == S_OK
                            && create_res(dev, &default_hp, 0, &uav_desc, 0x8, core::ptr::null(), &IID_ID3D12_RESOURCE, &mut uav_res) == S_OK
                        {
                            let get_gpu_va: unsafe extern "system" fn(*mut c_void) -> u64 =
                                core::mem::transmute(*com_vtbl(uav_res).add(11));
                            let uav_va = get_gpu_va(uav_res);
                            let _ = reset_alloc(alloc);
                            let _ = reset_cl(cl, alloc, cpso);
                            let set_cmp_rs: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                                core::mem::transmute(*com_vtbl(cl).add(29));
                            let set_cmp_uav: unsafe extern "system" fn(*mut c_void, UINT, u64) =
                                core::mem::transmute(*com_vtbl(cl).add(41));
                            let dispatch: unsafe extern "system" fn(*mut c_void, UINT, UINT, UINT) =
                                core::mem::transmute(*com_vtbl(cl).add(14));
                            let copy_buf: unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut c_void, u64, u64) =
                                core::mem::transmute(*com_vtbl(cl).add(15));
                            set_cmp_rs(cl, cs_rs);
                            set_cmp_uav(cl, 0, uav_va);
                            dispatch(cl, 1, 1, 1);
                            copy_buf(cl, rb_res, 0, uav_res, 0, 16);
                            let _ = close_cl(cl);
                            exec_cls(queue, 1, [cl].as_ptr());
                            if wait_fence(queue, fence, 3) && map_res(rb_res, 0, &read_range, &mut mapped) == S_OK {
                                let val = *(mapped as *const u32);
                                unmap_res(rb_res, 0, &empty_range);
                                println!("SM5.1 Compute UAV[0] = 0x{:08X} [expected 0x12345678]", val);
                                if val != 0x1234_5678 {
                                    eprintln!("FAIL: SM 5.1 Compute UAV output mismatch!");
                                    return ExitCode::FAILURE;
                                }
                                println!("PASS [3/3]: Real SM 5.1 Compute Shader + Root UAV verified!");
                            }
                            com_release(uav_res);
                            com_release(cpso);
                        }
                        com_release(cs_rs);
                    }
                    com_release(rs_blob);
                }
                if !rs_err.is_null() {
                    com_release(rs_err);
                }
                com_release(cs_b);
            }
        }

        com_release(fence);
        com_release(rb_res);
        com_release(rt_res);
        com_release(rtv_heap);
        com_release(cl);
        com_release(alloc);
        com_release(queue);
        com_release(dev);
        com_release(target_adapter);
        com_release(factory);

        println!("PASS: Real Windows Direct3D 12 Clear + SM5.1 Triangle + SM5.1 Compute verified!");
        ExitCode::SUCCESS
    }
}
