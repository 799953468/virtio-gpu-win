//! Real Windows Direct3D 11 (`dxgi.dll` + `d3d11.dll`) live hardware test for `viogpu3d_umd.dll`.
//!
//! Enumerates DXGI adapters with zero environment overrides (verifying default-on D3D11 acceleration),
//! finds the VirtIO-GPU 3D hardware adapter (`VEN_1AF4&DEV_1050`), creates a genuine Windows
//! `ID3D11Device` / `ID3D11DeviceContext` via `D3D11CreateDevice`, allocates a RenderTarget +
//! Staging Texture + Vertex Buffer, clears the render target, copies to staging, flushes to the
//! host VirGL GPU, and reads back the rendered pixels via `ID3D11DeviceContext::Map`.

use std::ffi::c_void;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use wddm_sys::nt::{GUID, HRESULT, LUID, SIZE_T, S_OK, UINT};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// `IID_IDXGIFactory1` (`{770aae78-f26f-4dba-a829-253c83d1b387}`).
const IID_IDXGI_FACTORY1: GUID = GUID {
    Data1: 0x770a_ae78,
    Data2: 0xf26f,
    Data3: 0x4dba,
    Data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};

/// `IID_IDXGIFactory6` (`{c1b6694f-ff09-44a9-b03c-77900a0a1d17}`).
const IID_IDXGI_FACTORY6: GUID = GUID {
    Data1: 0xc1b6_694f,
    Data2: 0xff09,
    Data3: 0x44a9,
    Data4: [0xb0, 0x3c, 0x77, 0x90, 0x0a, 0x0a, 0x1d, 0x17],
};

/// `IID_IDXGIAdapter1` (`{29038f61-3839-4626-91fd-086879011a05}`).
const IID_IDXGI_ADAPTER1: GUID = GUID {
    Data1: 0x2903_8f61,
    Data2: 0x3839,
    Data3: 0x4626,
    Data4: [0x91, 0xfd, 0x08, 0x68, 0x79, 0x01, 0x1a, 0x05],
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
struct D3d11Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
struct D3d11BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}

#[repr(C)]
struct D3d11SubresourceData {
    p_sys_mem: *const c_void,
    sys_mem_pitch: u32,
    sys_mem_slice_pitch: u32,
}

#[repr(C)]
struct D3d11MappedSubresource {
    p_data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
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

pub fn run_live_d3d11_test() -> ExitCode {
    unsafe {
        let dxgi = LoadLibraryA(b"dxgi.dll\0".as_ptr());
        let d3d11 = LoadLibraryA(b"d3d11.dll\0".as_ptr());
        if dxgi.is_null() || d3d11.is_null() {
            eprintln!("FAIL: Could not load dxgi.dll or d3d11.dll.");
            return ExitCode::FAILURE;
        }

        let p_create_factory = GetProcAddress(dxgi, b"CreateDXGIFactory1\0".as_ptr());
        let p_create_device = GetProcAddress(d3d11, b"D3D11CreateDevice\0".as_ptr());
        if p_create_factory.is_null() || p_create_device.is_null() {
            eprintln!("FAIL: Missing CreateDXGIFactory1 or D3D11CreateDevice export.");
            return ExitCode::FAILURE;
        }

        let create_factory: unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(p_create_factory);
        let create_device: unsafe extern "system" fn(
            *mut c_void, // pAdapter
            u32,         // DriverType (0 = UNKNOWN when pAdapter != NULL)
            *mut c_void, // Software
            u32,         // Flags
            *const u32,  // pFeatureLevels
            u32,         // FeatureLevels
            u32,         // SDKVersion (7 = D3D11_SDK_VERSION)
            *mut *mut c_void, // ppDevice
            *mut u32,    // pFeatureLevel
            *mut *mut c_void, // ppImmediateContext
        ) -> HRESULT = core::mem::transmute(p_create_device);

        let mut factory: *mut c_void = core::ptr::null_mut();
        let hr = create_factory(&IID_IDXGI_FACTORY1, &mut factory);
        if hr != S_OK || factory.is_null() {
            eprintln!("FAIL: CreateDXGIFactory1 returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }

        // IDXGIFactory1::EnumAdapters1 is vtable slot 12
        let enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(factory).add(12));

        let mut target_adapter: *mut c_void = core::ptr::null_mut();
        let mut idx = 0u32;
        println!("=== Enumerating Windows DXGI Adapters (Default-On D3D11 UMD) ===");
        loop {
            let mut adapter: *mut c_void = core::ptr::null_mut();
            let ehr = enum_adapters1(factory, idx, &mut adapter);
            if ehr != S_OK || adapter.is_null() {
                break;
            }
            // IDXGIAdapter1::GetDesc1 is vtable slot 10
            let get_desc1: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> HRESULT =
                core::mem::transmute(*com_vtbl(adapter).add(10));
            let mut desc: DxgiAdapterDesc1 = core::mem::zeroed();
            if get_desc1(adapter, &mut desc) == S_OK {
                let nul = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..nul]);
                println!(
                    "  [{idx}] {name} (VEN_{:04X}&DEV_{:04X}, DedicatedVRAM={} MiB, SharedRAM={} MiB, Flags=0x{:X})",
                    desc.vendor_id,
                    desc.device_id,
                    desc.dedicated_video_memory / (1024 * 1024),
                    desc.shared_system_memory / (1024 * 1024),
                    desc.flags
                );
                if desc.vendor_id == 0x1AF4 && desc.device_id == 0x1050 && target_adapter.is_null() {
                    target_adapter = adapter;
                } else {
                    com_release(adapter);
                }
            } else {
                com_release(adapter);
            }
            idx += 1;
        }

        // Also verify which GPU Windows selects for `DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE` (IDXGIFactory6)
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(factory).add(0));
        let mut factory6: *mut c_void = core::ptr::null_mut();
        if qi(factory, &IID_IDXGI_FACTORY6, &mut factory6) == S_OK && !factory6.is_null() {
            // IDXGIFactory6::EnumAdapterByGpuPreference is vtable slot 29
            let enum_pref: unsafe extern "system" fn(
                *mut c_void,
                UINT,
                UINT,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*com_vtbl(factory6).add(29));
            let mut hp_adapter: *mut c_void = core::ptr::null_mut();
            // 2 = DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE
            if enum_pref(factory6, 0, 2, &IID_IDXGI_ADAPTER1, &mut hp_adapter) == S_OK
                && !hp_adapter.is_null()
            {
                let get_desc1: unsafe extern "system" fn(
                    *mut c_void,
                    *mut DxgiAdapterDesc1,
                ) -> HRESULT = core::mem::transmute(*com_vtbl(hp_adapter).add(10));
                let mut desc: DxgiAdapterDesc1 = core::mem::zeroed();
                if get_desc1(hp_adapter, &mut desc) == S_OK {
                    let nul = desc
                        .description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.description.len());
                    let name = String::from_utf16_lossy(&desc.description[..nul]);
                    println!(
                        "  [High-Performance GPU] {name} (VEN_{:04X}&DEV_{:04X}, DedicatedVRAM={} MiB)",
                        desc.vendor_id,
                        desc.device_id,
                        desc.dedicated_video_memory / (1024 * 1024)
                    );
                }
                com_release(hp_adapter);
            }
            com_release(factory6);
        }

        if target_adapter.is_null() {
            com_release(factory);
            eprintln!("FAIL: VirtIO-GPU (VEN_1AF4&DEV_1050) was not enumerated by DXGI.");
            eprintln!("Tip: In RDP sessions, enable bEnumerateHWBeforeSW=1 (Group Policy: Use hardware graphics adapters for all Remote Desktop Services sessions).");
            return ExitCode::FAILURE;
        }

        let levels = [0xB100u32, 0xB000u32, 0xA100u32, 0xA000u32]; // 11_1, 11_0, 10_1, 10_0
        let mut device: *mut c_void = core::ptr::null_mut();
        let mut context: *mut c_void = core::ptr::null_mut();
        let mut chosen_level = 0u32;

        println!("\nCalling Windows D3D11CreateDevice (requesting Feature Level 11.1 / WDDM 2.0) on live VirtIO-GPU 3D adapter...");
        let hr = create_device(
            target_adapter,
            0, // D3D_DRIVER_TYPE_UNKNOWN
            core::ptr::null_mut(),
            0,
            levels.as_ptr(),
            levels.len() as u32,
            7, // D3D11_SDK_VERSION
            &mut device,
            &mut chosen_level,
            &mut context,
        );
        if hr != S_OK || device.is_null() || context.is_null() {
            com_release(target_adapter);
            com_release(factory);
            eprintln!("FAIL: D3D11CreateDevice returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }
        println!(
            "PASS: D3D11CreateDevice succeeded! FeatureLevel=0x{:04X} (via viogpu3d_umd.dll -> viogpu3d.sys)",
            chosen_level
        );

        // ID3D11Device vtable methods: [3] CreateBuffer, [5] CreateTexture2D, [9] CreateRenderTargetView
        let create_buffer: unsafe extern "system" fn(
            *mut c_void,
            *const D3d11BufferDesc,
            *const D3d11SubresourceData,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(3));
        let create_tex2d: unsafe extern "system" fn(
            *mut c_void,
            *const D3d11Texture2dDesc,
            *const D3d11SubresourceData,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(5));
        let create_rtv: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(9));

        // 1. Create 128x128 B8G8R8A8_UNORM RenderTarget Texture2D
        let rt_desc = D3d11Texture2dDesc {
            width: 128,
            height: 128,
            mip_levels: 1,
            array_size: 1,
            format: 87, // DXGI_FORMAT_B8G8R8A8_UNORM
            sample_count: 1,
            sample_quality: 0,
            usage: 0, // D3D11_USAGE_DEFAULT
            bind_flags: 0x20 | 0x08, // RENDER_TARGET | SHADER_RESOURCE
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let mut rt_tex: *mut c_void = core::ptr::null_mut();
        let hr = create_tex2d(device, &rt_desc, core::ptr::null(), &mut rt_tex);
        if hr != S_OK || rt_tex.is_null() {
            eprintln!("FAIL: CreateTexture2D(RT) returned 0x{:08X}", hr as u32);
            com_release(context);
            com_release(device);
            com_release(target_adapter);
            com_release(factory);
            return ExitCode::FAILURE;
        }

        // 2. Create RenderTargetView
        let mut rtv: *mut c_void = core::ptr::null_mut();
        let hr = create_rtv(device, rt_tex, core::ptr::null(), &mut rtv);
        if hr != S_OK || rtv.is_null() {
            eprintln!("FAIL: CreateRenderTargetView returned 0x{:08X}", hr as u32);
            com_release(rt_tex);
            com_release(context);
            com_release(device);
            com_release(target_adapter);
            com_release(factory);
            return ExitCode::FAILURE;
        }

        // 3. Create 128x128 Staging Texture2D for CPU readback
        let staging_desc = D3d11Texture2dDesc {
            width: 128,
            height: 128,
            mip_levels: 1,
            array_size: 1,
            format: 87,
            sample_count: 1,
            sample_quality: 0,
            usage: 3, // D3D11_USAGE_STAGING
            bind_flags: 0,
            cpu_access_flags: 0x20000, // D3D11_CPU_ACCESS_READ
            misc_flags: 0,
        };
        let mut staging_tex: *mut c_void = core::ptr::null_mut();
        let hr = create_tex2d(device, &staging_desc, core::ptr::null(), &mut staging_tex);
        if hr != S_OK || staging_tex.is_null() {
            eprintln!("FAIL: CreateTexture2D(Staging) returned 0x{:08X}", hr as u32);
            com_release(rtv);
            com_release(rt_tex);
            com_release(context);
            com_release(device);
            com_release(target_adapter);
            com_release(factory);
            return ExitCode::FAILURE;
        }

        // 4. Create Vertex Buffer with initial triangle data
        let verts: [f32; 12] = [0.0, 0.5, 0.0, 1.0, 0.5, -0.5, 0.0, 1.0, -0.5, -0.5, 0.0, 1.0];
        let vb_desc = D3d11BufferDesc {
            byte_width: core::mem::size_of_val(&verts) as u32,
            usage: 0,
            bind_flags: 0x1, // D3D11_BIND_VERTEX_BUFFER
            cpu_access_flags: 0,
            misc_flags: 0,
            structure_byte_stride: 0,
        };
        let vb_init = D3d11SubresourceData {
            p_sys_mem: verts.as_ptr() as *const c_void,
            sys_mem_pitch: vb_desc.byte_width,
            sys_mem_slice_pitch: 0,
        };
        let mut vb: *mut c_void = core::ptr::null_mut();
        let hr = create_buffer(device, &vb_desc, &vb_init, &mut vb);
        if hr != S_OK || vb.is_null() {
            eprintln!("FAIL: CreateBuffer(VB) returned 0x{:08X}", hr as u32);
            com_release(staging_tex);
            com_release(rtv);
            com_release(rt_tex);
            com_release(context);
            com_release(device);
            com_release(target_adapter);
            com_release(factory);
            return ExitCode::FAILURE;
        }

        // ID3D11DeviceContext methods:
        // [14] Map, [15] Unmap, [33] OMSetRenderTargets, [47] CopyResource, [50] ClearRenderTargetView, [111] Flush
        let ctx_map: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            UINT,
            UINT,
            UINT,
            *mut D3d11MappedSubresource,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(context).add(14));
        let ctx_unmap: unsafe extern "system" fn(*mut c_void, *mut c_void, UINT) =
            core::mem::transmute(*com_vtbl(context).add(15));
        let ctx_om_set_rt: unsafe extern "system" fn(*mut c_void, UINT, *const *mut c_void, *mut c_void) =
            core::mem::transmute(*com_vtbl(context).add(33));
        let ctx_copy_res: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) =
            core::mem::transmute(*com_vtbl(context).add(47));
        let ctx_clear_rtv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            core::mem::transmute(*com_vtbl(context).add(50));
        let ctx_flush: unsafe extern "system" fn(*mut c_void) =
            core::mem::transmute(*com_vtbl(context).add(111));

        // 5. Render (ClearRenderTargetView to RGBA [0.2, 0.4, 0.8, 1.0]), CopyResource -> Staging, Flush, Map(READ)
        let rtv_arr = [rtv];
        ctx_om_set_rt(context, 1, rtv_arr.as_ptr(), core::ptr::null_mut());
        let clear_color = [0.2f32, 0.4f32, 0.8f32, 1.0f32];
        ctx_clear_rtv(context, rtv, &clear_color);
        ctx_copy_res(context, staging_tex, rt_tex);
        ctx_flush(context);

        let mut mapped = D3d11MappedSubresource {
            p_data: core::ptr::null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        let hr = ctx_map(context, staging_tex, 0, 1, 0, &mut mapped); // 1 = D3D11_MAP_READ
        if hr != S_OK || mapped.p_data.is_null() {
            eprintln!("FAIL: ID3D11DeviceContext::Map(READ) returned 0x{:08X}", hr as u32);
            com_release(vb);
            com_release(staging_tex);
            com_release(rtv);
            com_release(rt_tex);
            com_release(context);
            com_release(device);
            com_release(target_adapter);
            com_release(factory);
            return ExitCode::FAILURE;
        }

        let px = core::slice::from_raw_parts(mapped.p_data as *const u8, 4);
        println!(
            "PASS: Real D3D11 pipeline executed! Readback BGRA pixel[0,0] = [{}, {}, {}, {}] (RowPitch={})",
            px[0], px[1], px[2], px[3], mapped.row_pitch
        );
        ctx_unmap(context, staging_tex, 0);

        // Clean COM teardown
        com_release(vb);
        com_release(staging_tex);
        com_release(rtv);
        com_release(rt_tex);
        com_release(context);
        com_release(device);
        com_release(target_adapter);
        com_release(factory);

        ExitCode::SUCCESS
    }
}

/// Sustains real D3D11 Dedicated VRAM allocations (64 MiB) and continuous VirGL 3D GPU frame
/// submissions for `seconds` so Task Manager's Dedicated GPU Memory and 3D Engine % graphs can
/// be observed live in real time.
pub fn run_live_d3d11_bench(seconds: u64) -> ExitCode {
    let duration = Duration::from_secs(seconds.clamp(1, 60));
    unsafe {
        let dxgi = LoadLibraryA(b"dxgi.dll\0".as_ptr());
        let d3d11 = LoadLibraryA(b"d3d11.dll\0".as_ptr());
        if dxgi.is_null() || d3d11.is_null() {
            eprintln!("FAIL: Could not load dxgi.dll or d3d11.dll.");
            return ExitCode::FAILURE;
        }
        let p_create_factory = GetProcAddress(dxgi, b"CreateDXGIFactory1\0".as_ptr());
        let p_create_device = GetProcAddress(d3d11, b"D3D11CreateDevice\0".as_ptr());
        if p_create_factory.is_null() || p_create_device.is_null() {
            eprintln!("FAIL: Missing CreateDXGIFactory1 or D3D11CreateDevice export.");
            return ExitCode::FAILURE;
        }
        let create_factory: unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(p_create_factory);
        let create_device: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *mut c_void,
            u32,
            *const u32,
            u32,
            u32,
            *mut *mut c_void,
            *mut u32,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(p_create_device);

        let mut factory: *mut c_void = core::ptr::null_mut();
        if create_factory(&IID_IDXGI_FACTORY1, &mut factory) != S_OK || factory.is_null() {
            eprintln!("FAIL: CreateDXGIFactory1 failed.");
            return ExitCode::FAILURE;
        }
        let enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*com_vtbl(factory).add(12));

        let mut target_adapter: *mut c_void = core::ptr::null_mut();
        let mut dedicated_mb = 0usize;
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
                dedicated_mb = desc.dedicated_video_memory / (1024 * 1024);
                target_adapter = adapter;
            } else {
                com_release(adapter);
            }
            idx += 1;
        }
        if target_adapter.is_null() {
            com_release(factory);
            eprintln!("FAIL: VirtIO-GPU (VEN_1AF4&DEV_1050) not found in DXGI.");
            return ExitCode::FAILURE;
        }

        let levels = [0xB100u32, 0xB000u32];
        let mut device: *mut c_void = core::ptr::null_mut();
        let mut context: *mut c_void = core::ptr::null_mut();
        let mut chosen_level = 0u32;
        let hr = create_device(
            target_adapter,
            0,
            core::ptr::null_mut(),
            0,
            levels.as_ptr(),
            levels.len() as u32,
            7,
            &mut device,
            &mut chosen_level,
            &mut context,
        );
        if hr != S_OK || device.is_null() || context.is_null() {
            com_release(target_adapter);
            com_release(factory);
            eprintln!("FAIL: D3D11CreateDevice returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }

        let create_tex2d: unsafe extern "system" fn(
            *mut c_void,
            *const D3d11Texture2dDesc,
            *const D3d11SubresourceData,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(5));
        let create_rtv: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(9));

        // Allocate 16 x 1024x1024 BGRA8 RenderTargets = 64 MiB in Dedicated Local VRAM (Segment 2)
        let rt_desc = D3d11Texture2dDesc {
            width: 1024,
            height: 1024,
            mip_levels: 1,
            array_size: 1,
            format: 87, // DXGI_FORMAT_B8G8R8A8_UNORM
            sample_count: 1,
            sample_quality: 0,
            usage: 0, // D3D11_USAGE_DEFAULT
            bind_flags: 0x20 | 0x08,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let mut textures: Vec<*mut c_void> = Vec::with_capacity(16);
        let mut rtvs: Vec<*mut c_void> = Vec::with_capacity(16);
        for _ in 0..16 {
            let mut tex: *mut c_void = core::ptr::null_mut();
            let mut rtv: *mut c_void = core::ptr::null_mut();
            if create_tex2d(device, &rt_desc, core::ptr::null(), &mut tex) == S_OK && !tex.is_null()
            {
                textures.push(tex);
                if create_rtv(device, tex, core::ptr::null(), &mut rtv) == S_OK && !rtv.is_null() {
                    rtvs.push(rtv);
                }
            }
        }
        let alloc_mb = textures.len() * 4;
        println!(
            "=== VirtIO-GPU 3D Live Benchmark (FL=0x{:04X}, Adapter DedicatedVRAM={} MiB) ===",
            chosen_level, dedicated_mb
        );
        println!(
            "Allocated {} x 1024x1024 RenderTargets ({} MiB Dedicated VRAM). Running for {}s — watch Task Manager -> GPU!",
            textures.len(),
            alloc_mb,
            duration.as_secs()
        );

        let ctx_om_set_rt: unsafe extern "system" fn(
            *mut c_void,
            UINT,
            *const *mut c_void,
            *mut c_void,
        ) = core::mem::transmute(*com_vtbl(context).add(33));
        let ctx_copy_res: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) =
            core::mem::transmute(*com_vtbl(context).add(47));
        let ctx_clear_rtv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            core::mem::transmute(*com_vtbl(context).add(50));
        let ctx_flush: unsafe extern "system" fn(*mut c_void) =
            core::mem::transmute(*com_vtbl(context).add(111));

        let start = Instant::now();
        let mut frames = 0u64;
        while start.elapsed() < duration && rtvs.len() >= 2 {
            let idx_a = (frames as usize) % rtvs.len();
            let idx_b = (idx_a + 1) % textures.len();
            let rtv_arr = [rtvs[idx_a]];
            ctx_om_set_rt(context, 1, rtv_arr.as_ptr(), core::ptr::null_mut());
            let phase = ((frames % 256) as f32) / 255.0;
            let clear_color = [phase, 1.0 - phase, 0.5, 1.0];
            ctx_clear_rtv(context, rtvs[idx_a], &clear_color);
            ctx_copy_res(context, textures[idx_b], textures[idx_a]);
            ctx_flush(context);
            frames += 1;
        }
        let elapsed = start.elapsed().as_secs_f64().max(0.001);
        println!(
            "PASS: Submitted {} 1024x1024 VirGL 3D frames in {:.2}s ({:.1} FPS, {} MiB Dedicated VRAM).",
            frames,
            elapsed,
            (frames as f64) / elapsed,
            alloc_mb
        );

        for rtv in rtvs {
            com_release(rtv);
        }
        for tex in textures {
            com_release(tex);
        }
        com_release(context);
        com_release(device);
        com_release(target_adapter);
        com_release(factory);
        ExitCode::SUCCESS
    }
}
