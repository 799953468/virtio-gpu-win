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

        println!("\nCalling Windows D3D11CreateDevice (BGRA_SUPPORT, Feature Level 11.1 / WDDM 2.0) on live VirtIO-GPU 3D adapter...");
        let hr = create_device(
            target_adapter,
            0, // D3D_DRIVER_TYPE_UNKNOWN
            core::ptr::null_mut(),
            0x20, // D3D11_CREATE_DEVICE_BGRA_SUPPORT (required by DWM, Direct2D, and ANGLE)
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

        // Verify mandatory FL11 4x MSAA support (required by Chromium/Edge ANGLE + Skia) via
        // ID3D11Device::CheckFormatSupport [29] and CheckMultisampleQualityLevels [30].
        let check_format_support: unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> HRESULT =
            core::mem::transmute(*com_vtbl(device).add(29));
        let check_msaa_levels: unsafe extern "system" fn(*mut c_void, u32, u32, *mut u32) -> HRESULT =
            core::mem::transmute(*com_vtbl(device).add(30));
        const D3D11_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET: u32 = 0x0001_0000;
        for &(fmt, label) in &[(87u32, "B8G8R8A8_UNORM"), (45u32, "D24_UNORM_S8_UINT")] {
            let mut sup = 0u32;
            let mut q4 = 0u32;
            let fhr = check_format_support(device, fmt, &mut sup);
            let qhr = check_msaa_levels(device, fmt, 4, &mut q4);
            if fhr != S_OK || qhr != S_OK || (sup & D3D11_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET) == 0 || q4 == 0 {
                eprintln!(
                    "FAIL: MSAA4 check failed for {label} (fmt={fmt}): fhr=0x{:08X} sup=0x{:08X} qhr=0x{:08X} q4={q4}",
                    fhr as u32, sup, qhr as u32
                );
                com_release(context);
                com_release(device);
                com_release(target_adapter);
                com_release(factory);
                return ExitCode::FAILURE;
            }
            println!("PASS: {label} CheckFormatSupport=0x{sup:08X}, MSAA4 quality_levels={q4}");
        }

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

#[repr(C)]
struct D3d11InputElementDesc {
    semantic_name: *const u8,
    semantic_index: u32,
    format: u32,
    input_slot: u32,
    aligned_byte_offset: u32,
    input_slot_class: u32,
    instance_data_step_rate: u32,
}

#[repr(C)]
struct D3d11Viewport {
    top_left_x: f32,
    top_left_y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
struct D3d11Box {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[repr(C)]
struct D3d11RenderTargetBlendDesc {
    blend_enable: i32,
    src_blend: u32,
    dest_blend: u32,
    blend_op: u32,
    src_blend_alpha: u32,
    dest_blend_alpha: u32,
    blend_op_alpha: u32,
    render_target_write_mask: u8,
}

#[repr(C)]
struct D3d11BlendDesc {
    alpha_to_coverage_enable: i32,
    independent_blend_enable: i32,
    render_target: [D3d11RenderTargetBlendDesc; 8],
}

#[repr(C)]
struct D3d11SamplerDesc {
    filter: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison_func: u32,
    border_color: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

/// Full Direct2D / DirectWrite / SM5.0 HLSL end-to-end live GPU render verification:
/// - Compiles real `vs_5_0` and `ps_5_0` HLSL shaders with `D3DCompiler_47.dll`
/// - Exercises `cb0` (`CONST[1]` VirGL UBO), 2 vertex buffer slots (`IASetVertexBuffers` with
///   `start_slot = 1` + `DrawInstanced`), 2 SRVs (`B8G8R8A8_UNORM` + `A8_UNORM` glyph mask)
///   sharing 1 sampler `s0`, `UpdateSubresource` sub-box upload, SM5 `lt`/`movc` branching,
///   alpha blending (`SRC_ALPHA / INV_SRC_ALPHA`), and CPU staging readback verification.
pub fn run_live_d3d11_render_test() -> ExitCode {
    const HLSL_SRC: &[u8] = br#"
cbuffer Params : register(b0) {
    float4 tint_color;
    float4 rect_scale_offset;
};

struct VSIn {
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
    float2 inst_offset : INSTOFFSET;
};

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};

VSOut VSMain(VSIn i) {
    VSOut o;
    float2 p = i.pos * rect_scale_offset.xy + rect_scale_offset.zw + i.inst_offset;
    o.pos = float4(p, 0.0, 1.0);
    o.uv = i.uv;
    o.col = tint_color;
    return o;
}

Texture2D colorTex : register(t0);
Texture2D<float4> glyphMask : register(t1);
SamplerState sharedSamp : register(s0);

float4 PSMain(VSOut i) : SV_Target {
    float4 baseCol = colorTex.Sample(sharedSamp, i.uv);
    float maskA = glyphMask.Sample(sharedSamp, i.uv).a;
    // Forces SM5 float comparison (lt/ge) + movc (UCMP) selection just like Direct2D text shaders
    float effAlpha = (maskA > 0.25) ? maskA : 0.0;
    float3 rgb = baseCol.rgb * i.col.rgb;
    return float4(rgb, effAlpha);
}
"#;

    unsafe {
        let dxgi = LoadLibraryA(b"dxgi.dll\0".as_ptr());
        let d3d11 = LoadLibraryA(b"d3d11.dll\0".as_ptr());
        let compiler = LoadLibraryA(b"d3dcompiler_47.dll\0".as_ptr());
        if dxgi.is_null() || d3d11.is_null() || compiler.is_null() {
            eprintln!("FAIL: Could not load dxgi.dll, d3d11.dll, or d3dcompiler_47.dll.");
            return ExitCode::FAILURE;
        }
        let p_create_factory = GetProcAddress(dxgi, b"CreateDXGIFactory1\0".as_ptr());
        let p_create_device = GetProcAddress(d3d11, b"D3D11CreateDevice\0".as_ptr());
        let p_d3d_compile = GetProcAddress(compiler, b"D3DCompile\0".as_ptr());
        if p_create_factory.is_null() || p_create_device.is_null() || p_d3d_compile.is_null() {
            eprintln!("FAIL: Missing DXGI/D3D11/D3DCompile exports.");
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
        let d3d_compile: unsafe extern "system" fn(
            *const c_void,
            SIZE_T,
            *const u8,
            *const c_void,
            *const c_void,
            *const u8,
            *const u8,
            UINT,
            UINT,
            *mut *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(p_d3d_compile);

        let compile_hlsl = |entry: &[u8], target: &[u8]| -> Option<(*mut c_void, *const u8, usize)> {
            let mut blob: *mut c_void = core::ptr::null_mut();
            let mut errs: *mut c_void = core::ptr::null_mut();
            let hr = d3d_compile(
                HLSL_SRC.as_ptr() as *const c_void,
                HLSL_SRC.len(),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
                entry.as_ptr(),
                target.as_ptr(),
                0,
                0,
                &mut blob,
                &mut errs,
            );
            if hr != S_OK || blob.is_null() {
                if !errs.is_null() {
                    let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const u8 =
                        core::mem::transmute(*com_vtbl(errs).add(3));
                    let get_sz: unsafe extern "system" fn(*mut c_void) -> SIZE_T =
                        core::mem::transmute(*com_vtbl(errs).add(4));
                    let msg = core::slice::from_raw_parts(get_ptr(errs), get_sz(errs));
                    eprintln!("FAIL: D3DCompile error: {}", String::from_utf8_lossy(msg));
                    com_release(errs);
                } else {
                    eprintln!("FAIL: D3DCompile returned 0x{:08X}", hr as u32);
                }
                return None;
            }
            if !errs.is_null() {
                com_release(errs);
            }
            let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const u8 =
                core::mem::transmute(*com_vtbl(blob).add(3));
            let get_sz: unsafe extern "system" fn(*mut c_void) -> SIZE_T =
                core::mem::transmute(*com_vtbl(blob).add(4));
            Some((blob, get_ptr(blob), get_sz(blob)))
        };

        let Some((vs_blob, vs_ptr, vs_len)) = compile_hlsl(b"VSMain\0", b"vs_5_0\0") else {
            return ExitCode::FAILURE;
        };
        let Some((ps_blob, ps_ptr, ps_len)) = compile_hlsl(b"PSMain\0", b"ps_5_0\0") else {
            com_release(vs_blob);
            return ExitCode::FAILURE;
        };

        // Find VirtIO-GPU adapter
        let mut factory: *mut c_void = core::ptr::null_mut();
        if create_factory(&IID_IDXGI_FACTORY1, &mut factory) != S_OK || factory.is_null() {
            com_release(ps_blob);
            com_release(vs_blob);
            eprintln!("FAIL: CreateDXGIFactory1 failed.");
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
            com_release(ps_blob);
            com_release(vs_blob);
            eprintln!("FAIL: VirtIO-GPU (VEN_1AF4&DEV_1050) not enumerated by DXGI.");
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
            com_release(ps_blob);
            com_release(vs_blob);
            eprintln!("FAIL: D3D11CreateDevice returned 0x{:08X}", hr as u32);
            return ExitCode::FAILURE;
        }

        println!("=== VirtIO-GPU 3D Live SM5 HLSL Direct2D/Glyph Render Test (FL=0x{:04X}) ===", chosen_level);

        // Device methods
        let create_buffer: unsafe extern "system" fn(*mut c_void, *const D3d11BufferDesc, *const D3d11SubresourceData, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(3));
        let create_tex2d: unsafe extern "system" fn(*mut c_void, *const D3d11Texture2dDesc, *const D3d11SubresourceData, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(5));
        let create_srv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(7));
        let create_rtv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(9));
        let create_input_layout: unsafe extern "system" fn(*mut c_void, *const D3d11InputElementDesc, UINT, *const u8, SIZE_T, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(11));
        let create_vs: unsafe extern "system" fn(*mut c_void, *const u8, SIZE_T, *mut c_void, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(12));
        let create_ps: unsafe extern "system" fn(*mut c_void, *const u8, SIZE_T, *mut c_void, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(15));
        let create_blend: unsafe extern "system" fn(*mut c_void, *const D3d11BlendDesc, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(20));
        let create_sampler: unsafe extern "system" fn(*mut c_void, *const D3d11SamplerDesc, *mut *mut c_void) -> HRESULT = core::mem::transmute(*com_vtbl(device).add(23));

        // Context methods
        let vs_set_cbs: unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void) = core::mem::transmute(*com_vtbl(context).add(7));
        let ps_set_srvs: unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void) = core::mem::transmute(*com_vtbl(context).add(8));
        let ps_set_shader: unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, UINT) = core::mem::transmute(*com_vtbl(context).add(9));
        let ps_set_samplers: unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void) = core::mem::transmute(*com_vtbl(context).add(10));
        let vs_set_shader: unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, UINT) = core::mem::transmute(*com_vtbl(context).add(11));
        let ctx_map: unsafe extern "system" fn(*mut c_void, *mut c_void, UINT, UINT, UINT, *mut D3d11MappedSubresource) -> HRESULT = core::mem::transmute(*com_vtbl(context).add(14));
        let ctx_unmap: unsafe extern "system" fn(*mut c_void, *mut c_void, UINT) = core::mem::transmute(*com_vtbl(context).add(15));
        let ia_set_layout: unsafe extern "system" fn(*mut c_void, *mut c_void) = core::mem::transmute(*com_vtbl(context).add(17));
        let ia_set_vbs: unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void, *const UINT, *const UINT) = core::mem::transmute(*com_vtbl(context).add(18));
        let draw_instanced: unsafe extern "system" fn(*mut c_void, UINT, UINT, UINT, UINT) = core::mem::transmute(*com_vtbl(context).add(21));
        let ia_set_topo: unsafe extern "system" fn(*mut c_void, UINT) = core::mem::transmute(*com_vtbl(context).add(24));
        let om_set_rt: unsafe extern "system" fn(*mut c_void, UINT, *const *mut c_void, *mut c_void) = core::mem::transmute(*com_vtbl(context).add(33));
        let om_set_blend: unsafe extern "system" fn(*mut c_void, *mut c_void, *const [f32; 4], UINT) = core::mem::transmute(*com_vtbl(context).add(35));
        let rs_set_vps: unsafe extern "system" fn(*mut c_void, UINT, *const D3d11Viewport) = core::mem::transmute(*com_vtbl(context).add(44));
        let copy_res: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) = core::mem::transmute(*com_vtbl(context).add(47));
        let update_subres: unsafe extern "system" fn(*mut c_void, *mut c_void, UINT, *const D3d11Box, *const c_void, UINT, UINT) = core::mem::transmute(*com_vtbl(context).add(48));
        let clear_rtv: unsafe extern "system" fn(*mut c_void, *mut c_void, *const [f32; 4]) = core::mem::transmute(*com_vtbl(context).add(50));
        let ctx_flush: unsafe extern "system" fn(*mut c_void) = core::mem::transmute(*com_vtbl(context).add(111));

        // 1. Shaders & InputLayout (2 slots: slot 0 per-vertex POS+UV, slot 1 per-instance INSTOFFSET)
        let mut vs: *mut c_void = core::ptr::null_mut();
        let mut ps: *mut c_void = core::ptr::null_mut();
        let mut layout: *mut c_void = core::ptr::null_mut();
        let ied = [
            D3d11InputElementDesc {
                semantic_name: b"POSITION\0".as_ptr(),
                semantic_index: 0,
                format: 16, // DXGI_FORMAT_R32G32_FLOAT
                input_slot: 0,
                aligned_byte_offset: 0,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
            D3d11InputElementDesc {
                semantic_name: b"TEXCOORD\0".as_ptr(),
                semantic_index: 0,
                format: 16,
                input_slot: 0,
                aligned_byte_offset: 8,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
            D3d11InputElementDesc {
                semantic_name: b"INSTOFFSET\0".as_ptr(),
                semantic_index: 0,
                format: 16,
                input_slot: 1,
                aligned_byte_offset: 0,
                input_slot_class: 1, // D3D11_INPUT_PER_INSTANCE_DATA
                instance_data_step_rate: 1,
            },
        ];
        if create_vs(device, vs_ptr, vs_len, core::ptr::null_mut(), &mut vs) != S_OK
            || create_ps(device, ps_ptr, ps_len, core::ptr::null_mut(), &mut ps) != S_OK
            || create_input_layout(device, ied.as_ptr(), ied.len() as u32, vs_ptr, vs_len, &mut layout) != S_OK
        {
            eprintln!("FAIL: Creating VS/PS/InputLayout failed.");
            return ExitCode::FAILURE;
        }

        // 2. RenderTarget + Staging (64x64 BGRA8)
        let rt_desc = D3d11Texture2dDesc {
            width: 64,
            height: 64,
            mip_levels: 1,
            array_size: 1,
            format: 87, // B8G8R8A8_UNORM
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: 0x20 | 0x08,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let stg_desc = D3d11Texture2dDesc {
            usage: 3,
            bind_flags: 0,
            cpu_access_flags: 0x20000,
            ..rt_desc
        };
        let mut rt_tex: *mut c_void = core::ptr::null_mut();
        let mut stg_tex: *mut c_void = core::ptr::null_mut();
        let mut rtv: *mut c_void = core::ptr::null_mut();
        if create_tex2d(device, &rt_desc, core::ptr::null(), &mut rt_tex) != S_OK
            || create_tex2d(device, &stg_desc, core::ptr::null(), &mut stg_tex) != S_OK
            || create_rtv(device, rt_tex, core::ptr::null(), &mut rtv) != S_OK
        {
            eprintln!("FAIL: Creating RT/Staging/RTV failed.");
            return ExitCode::FAILURE;
        }

        // 3. t0: 16x16 BGRA8 color texture (filled via UpdateSubresource sub-box to [B=0, G=255, R=255, A=255] = yellow)
        let col_desc = D3d11Texture2dDesc {
            width: 16,
            height: 16,
            mip_levels: 1,
            array_size: 1,
            format: 87,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: 0x08, // SRV
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let mut col_tex: *mut c_void = core::ptr::null_mut();
        let mut col_srv: *mut c_void = core::ptr::null_mut();
        if create_tex2d(device, &col_desc, core::ptr::null(), &mut col_tex) != S_OK
            || create_srv(device, col_tex, core::ptr::null(), &mut col_srv) != S_OK
        {
            eprintln!("FAIL: Creating t0 color texture/SRV failed.");
            return ExitCode::FAILURE;
        }
        let col_pixels = vec![0xFF_FF_FF_00u32; 16 * 16]; // BGRA: B=0, G=255, R=255, A=255
        let full_box = D3d11Box {
            left: 0,
            top: 0,
            front: 0,
            right: 16,
            bottom: 16,
            back: 1,
        };
        update_subres(
            context,
            col_tex,
            0,
            &full_box,
            col_pixels.as_ptr() as *const c_void,
            16 * 4,
            16 * 16 * 4,
        );

        // 4. t1: 16x16 DXGI_FORMAT_A8_UNORM (65) DirectWrite glyph mask texture (coverage = 0x80 = ~0.502)
        let glyph_desc = D3d11Texture2dDesc {
            format: 65, // DXGI_FORMAT_A8_UNORM
            ..col_desc
        };
        let mut glyph_tex: *mut c_void = core::ptr::null_mut();
        let mut glyph_srv: *mut c_void = core::ptr::null_mut();
        if create_tex2d(device, &glyph_desc, core::ptr::null(), &mut glyph_tex) != S_OK
            || create_srv(device, glyph_tex, core::ptr::null(), &mut glyph_srv) != S_OK
        {
            eprintln!("FAIL: Creating t1 A8_UNORM glyph texture/SRV failed.");
            return ExitCode::FAILURE;
        }
        let glyph_pixels = vec![0x80u8; 16 * 16];
        update_subres(
            context,
            glyph_tex,
            0,
            &full_box,
            glyph_pixels.as_ptr() as *const c_void,
            16,
            256,
        );

        // 5. Shared sampler s0 + Alpha blend state (SRC_ALPHA / INV_SRC_ALPHA)
        let samp_desc = D3d11SamplerDesc {
            filter: 0x15, // D3D11_FILTER_MIN_MAG_MIP_LINEAR
            address_u: 3, // CLAMP
            address_v: 3,
            address_w: 3,
            mip_lod_bias: 0.0,
            max_anisotropy: 1,
            comparison_func: 1,
            border_color: [0.0; 4],
            min_lod: 0.0,
            max_lod: 3.4e38,
        };
        let mut samp: *mut c_void = core::ptr::null_mut();
        let mut blend_desc: D3d11BlendDesc = core::mem::zeroed();
        blend_desc.render_target[0] = D3d11RenderTargetBlendDesc {
            blend_enable: 1,
            src_blend: 5,       // D3D11_BLEND_SRC_ALPHA
            dest_blend: 6,      // D3D11_BLEND_INV_SRC_ALPHA
            blend_op: 1,        // ADD
            src_blend_alpha: 2, // ONE
            dest_blend_alpha: 1, // ZERO
            blend_op_alpha: 1,
            render_target_write_mask: 0x0F,
        };
        let mut blend_state: *mut c_void = core::ptr::null_mut();
        if create_sampler(device, &samp_desc, &mut samp) != S_OK
            || create_blend(device, &blend_desc, &mut blend_state) != S_OK
        {
            eprintln!("FAIL: Creating Sampler/BlendState failed.");
            return ExitCode::FAILURE;
        }

        // 6. cb0 (tint_color = [1.0, 0.5, 0.0, 1.0], rect_scale_offset = [0.5, 0.5, 0.0, 0.0])
        // Combined with t0 (R=1, G=1, B=0) -> src RGB = (1.0, 0.5, 0.0), src A = 0.502 (from A8_UNORM t1)
        // Blended over clear BG (R=0.0, G=0.0, B=0.4, A=1.0):
        //   out R = 1.0 * 0.502 + 0.0 * 0.498 = 0.502 (~128)
        //   out G = 0.5 * 0.502 + 0.0 * 0.498 = 0.251 (~64)
        //   out B = 0.0 * 0.502 + 0.4 * 0.498 = 0.199 (~51)
        let cb_data: [f32; 8] = [1.0, 0.5, 0.0, 1.0, 0.5, 0.5, 0.0, 0.0];
        let cb_desc = D3d11BufferDesc {
            byte_width: 32,
            usage: 0,
            bind_flags: 0x04, // CONSTANT_BUFFER
            cpu_access_flags: 0,
            misc_flags: 0,
            structure_byte_stride: 0,
        };
        let cb_init = D3d11SubresourceData {
            p_sys_mem: cb_data.as_ptr() as *const c_void,
            sys_mem_pitch: 32,
            sys_mem_slice_pitch: 0,
        };
        let mut cb0: *mut c_void = core::ptr::null_mut();
        if create_buffer(device, &cb_desc, &cb_init, &mut cb0) != S_OK {
            eprintln!("FAIL: Creating cb0 failed.");
            return ExitCode::FAILURE;
        }

        // 7. Two VBs: slot 0 = unit quad [-1..1], slot 1 = per-instance offset (0, 0)
        // Scaled by cb0 rect_scale_offset (0.5, 0.5) -> covers center NDC [-0.5..0.5] (pixels 16..48)!
        let quad_verts: [f32; 24] = [
            -1.0, -1.0, 0.0, 1.0,
            -1.0,  1.0, 0.0, 0.0,
             1.0,  1.0, 1.0, 0.0,
            -1.0, -1.0, 0.0, 1.0,
             1.0,  1.0, 1.0, 0.0,
             1.0, -1.0, 1.0, 1.0,
        ];
        let inst_offsets: [f32; 2] = [0.0, 0.0];
        let vb0_desc = D3d11BufferDesc {
            byte_width: core::mem::size_of_val(&quad_verts) as u32,
            usage: 0,
            bind_flags: 0x01,
            cpu_access_flags: 0,
            misc_flags: 0,
            structure_byte_stride: 0,
        };
        let vb1_desc = D3d11BufferDesc {
            byte_width: core::mem::size_of_val(&inst_offsets) as u32,
            ..vb0_desc
        };
        let vb0_init = D3d11SubresourceData {
            p_sys_mem: quad_verts.as_ptr() as *const c_void,
            sys_mem_pitch: vb0_desc.byte_width,
            sys_mem_slice_pitch: 0,
        };
        let vb1_init = D3d11SubresourceData {
            p_sys_mem: inst_offsets.as_ptr() as *const c_void,
            sys_mem_pitch: vb1_desc.byte_width,
            sys_mem_slice_pitch: 0,
        };
        let mut vb0: *mut c_void = core::ptr::null_mut();
        let mut vb1: *mut c_void = core::ptr::null_mut();
        if create_buffer(device, &vb0_desc, &vb0_init, &mut vb0) != S_OK
            || create_buffer(device, &vb1_desc, &vb1_init, &mut vb1) != S_OK
        {
            eprintln!("FAIL: Creating VB0/VB1 failed.");
            return ExitCode::FAILURE;
        }

        // 8. Bind full Direct2D-like pipeline & DrawInstanced
        let vp = D3d11Viewport {
            top_left_x: 0.0,
            top_left_y: 0.0,
            width: 64.0,
            height: 64.0,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let rtvs = [rtv];
        om_set_rt(context, 1, rtvs.as_ptr(), core::ptr::null_mut());
        let bg = [0.0f32, 0.0f32, 0.4f32, 1.0f32];
        clear_rtv(context, rtv, &bg);
        rs_set_vps(context, 1, &vp);
        let bf = [1.0f32; 4];
        om_set_blend(context, blend_state, &bf, 0xFFFF_FFFF);
        ia_set_layout(context, layout);
        ia_set_topo(context, 4); // TRIANGLELIST
        // Deliberately bind slot 0 and slot 1 in TWO separate calls (just like Direct2D/XAML!)
        let vb0_arr = [vb0];
        let vb0_stride = [16u32];
        let vb0_off = [0u32];
        ia_set_vbs(context, 0, 1, vb0_arr.as_ptr(), vb0_stride.as_ptr(), vb0_off.as_ptr());
        let vb1_arr = [vb1];
        let vb1_stride = [8u32];
        let vb1_off = [0u32];
        ia_set_vbs(context, 1, 1, vb1_arr.as_ptr(), vb1_stride.as_ptr(), vb1_off.as_ptr());

        vs_set_shader(context, vs, core::ptr::null(), 0);
        ps_set_shader(context, ps, core::ptr::null(), 0);
        let cbs = [cb0];
        vs_set_cbs(context, 0, 1, cbs.as_ptr());
        let srvs = [col_srv, glyph_srv];
        ps_set_srvs(context, 0, 2, srvs.as_ptr());
        let samps = [samp];
        ps_set_samplers(context, 0, 1, samps.as_ptr());

        draw_instanced(context, 6, 1, 0, 0);
        copy_res(context, stg_tex, rt_tex);
        ctx_flush(context);

        let mut mapped = D3d11MappedSubresource {
            p_data: core::ptr::null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        if ctx_map(context, stg_tex, 0, 1, 0, &mut mapped) != S_OK || mapped.p_data.is_null() {
            eprintln!("FAIL: Staging Map(READ) failed.");
            return ExitCode::FAILURE;
        }

        let base = mapped.p_data as *const u8;
        let rp = mapped.row_pitch as usize;
        // Corner pixel (4, 4) -> outside quad -> must be clear BGRA [102, 0, 0, 255]
        let corner = core::slice::from_raw_parts(base.add(4 * rp + 4 * 4), 4);
        // Center pixel (32, 32) -> inside quad -> blended BGRA ~ [51, 64, 128, 128]
        let center = core::slice::from_raw_parts(base.add(32 * rp + 32 * 4), 4);
        println!(
            "  Corner [4,4]   BGRA = [{}, {}, {}, {}] (expected ~[102, 0, 0, 255])",
            corner[0], corner[1], corner[2], corner[3]
        );
        println!(
            "  Center [32,32] BGRA = [{}, {}, {}, {}] (expected ~[51, 64, 128, 128])",
            center[0], center[1], center[2], center[3]
        );

        let close = |got: u8, exp: u8| -> bool { got.abs_diff(exp) <= 8 };
        let ok = close(corner[0], 102)
            && close(corner[1], 0)
            && close(corner[2], 0)
            && close(center[0], 51)
            && close(center[1], 64)
            && close(center[2], 128);

        ctx_unmap(context, stg_tex, 0);

        for obj in [
            vb1, vb0, cb0, blend_state, samp, glyph_srv, glyph_tex, col_srv, col_tex, rtv, stg_tex,
            rt_tex, layout, ps, vs, context, device, target_adapter, factory, ps_blob, vs_blob,
        ] {
            com_release(obj);
        }

        if ok {
            println!("PASS: Real SM5 HLSL Direct2D/DirectWrite/A8_UNORM/UBO/Multi-VB/Blend pipeline rendered exact pixels on QEMU VirGL!");
            ExitCode::SUCCESS
        } else {
            eprintln!("FAIL: Rendered pixels did not match expected blended output!");
            ExitCode::FAILURE
        }
    }
}
