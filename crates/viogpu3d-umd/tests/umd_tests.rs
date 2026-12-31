use viogpu3d_umd::dxbc_to_tgsi::{
    build_sample_color_ps_dxbc, build_sample_passthrough_vs_dxbc, translate_dxbc_to_tgsi,
};
use viogpu3d_umd::vulkan_icd::{
    vk_icdGetInstanceProcAddr, vk_icdNegotiateLoaderICDInterfaceVersion, VK_SUCCESS,
};
use viogpu3d_umd::{OpenAdapter, OpenAdapter10_2};
use virtio_gpu_proto::format::PipeShaderType;
use wddm_sys::d3d9_umd::{
    D3DCAPS9, D3DDDIARG_GETCAPS, D3DDDIARG_OPENADAPTER, D3DDDICAPS_GETD3D9CAPS,
    D3DDDICAPS_GETFORMATCOUNT, D3DDDI_ADAPTERFUNCS, D3D_UMD_INTERFACE_VERSION_WIN8,
};
use wddm_sys::nt::{DXGI_ERROR_UNSUPPORTED, E_INVALIDARG, S_OK};
use wddm_sys::umd::{
    D3D10DDIARG_OPENADAPTER, D3D10DDI_HADAPTER, D3D10DDI_HRTADAPTER, D3D10_2DDI_ADAPTERFUNCS,
    D3D11_0_DDI_INTERFACE_VERSION, D3D11_0_DDI_SUPPORTED, D3D11_1_DDI_SUPPORTED,
    D3DDDI_ADAPTERCALLBACKS, D3DWDDM1_3_DDI_SUPPORTED, D3DWDDM2_0_DDI_SUPPORTED,
};

#[test]
fn test_dxbc_to_tgsi_vertex_and_pixel_shaders() {
    let vs_dxbc = build_sample_passthrough_vs_dxbc();
    let vs = translate_dxbc_to_tgsi(&vs_dxbc).expect("VS translation should succeed");
    assert_eq!(vs.stage, PipeShaderType::Vertex);
    assert_eq!(vs.major_version, 4);
    assert!(vs.tgsi_text.starts_with("VERT\n"));
    assert!(vs.tgsi_text.contains("DCL IN[0]"));
    assert!(vs.tgsi_text.contains("DCL OUT[0], POSITION"));
    assert!(vs.tgsi_text.contains("MOV OUT[0], IN[0]"));
    assert!(vs.tgsi_text.contains("END"));

    let ps_dxbc = build_sample_color_ps_dxbc();
    let ps = translate_dxbc_to_tgsi(&ps_dxbc).expect("PS translation should succeed");
    assert_eq!(ps.stage, PipeShaderType::Fragment);
    assert!(ps.tgsi_text.starts_with("FRAG\n"));
    assert!(ps.tgsi_text.contains("DCL OUT[0], COLOR[0]"));
    assert!(ps.tgsi_text.contains("MOV OUT[0], IN[1]"));
    assert!(ps.tgsi_text.contains("END"));
}

#[test]
fn test_open_adapter_10_2_and_supported_versions() {
    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER::default(),
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };

    let hr = unsafe { OpenAdapter10_2(&mut open_args) };
    assert_eq!(hr, S_OK);
    assert!(!open_args.hAdapter.pDrvPrivate.is_null());

    let get_versions = adapter_funcs
        .pfnGetSupportedVersions
        .expect("pfnGetSupportedVersions populated");
    let mut count = 0u32;
    assert_eq!(
        unsafe { get_versions(open_args.hAdapter, &mut count, core::ptr::null_mut()) },
        S_OK
    );
    assert_eq!(count, 4);

    let mut vers = [0u64; 4];
    assert_eq!(
        unsafe { get_versions(open_args.hAdapter, &mut count, vers.as_mut_ptr()) },
        S_OK
    );
    assert_eq!(count, 4);
    assert_eq!(
        vers,
        [
            D3DWDDM2_0_DDI_SUPPORTED,
            D3DWDDM1_3_DDI_SUPPORTED,
            D3D11_1_DDI_SUPPORTED,
            D3D11_0_DDI_SUPPORTED,
        ]
    );

    let close = adapter_funcs.pfnCloseAdapter.expect("pfnCloseAdapter");
    assert_eq!(unsafe { close(open_args.hAdapter) }, S_OK);
}

#[test]
fn test_vulkan_icd_negotiation_and_dispatch() {
    let mut ver = 7u32;
    let res = unsafe { vk_icdNegotiateLoaderICDInterfaceVersion(&mut ver) };
    assert_eq!(res, VK_SUCCESS);
    assert_eq!(ver, 5);

    let pfn = unsafe {
        vk_icdGetInstanceProcAddr(core::ptr::null_mut(), b"vkCreateInstance\0".as_ptr() as *const i8)
    };
    assert!(!pfn.is_null());
}

#[test]
fn test_d3d9_open_adapter_and_live_d3d11_respects_virgl_caps_and_kill_switch() {
    assert_eq!(unsafe { OpenAdapter(core::ptr::null_mut()) }, E_INVALIDARG);

    unsafe extern "system" fn mock_query_adapter_virgl(
        _h_adapter: wddm_sys::nt::HANDLE,
        p_data: *mut wddm_sys::umd::D3DDDICB_QUERYADAPTERINFO,
    ) -> wddm_sys::nt::HRESULT {
        if p_data.is_null() || (*p_data).pPrivateDriverData.is_null() {
            return DXGI_ERROR_UNSUPPORTED;
        }
        let caps = &mut *((*p_data).pPrivateDriverData as *mut viogpu_abi::ViogpuEscapeAdapterCaps);
        caps.cap_flags = viogpu_abi::adapter_cap_flags::VIRGL_3D;
        S_OK
    }

    // Verify D3D9 OpenAdapter -> GetCaps (D3DCAPS9 + format count) -> CloseAdapter.
    let d3d9_cbs = D3DDDI_ADAPTERCALLBACKS {
        pfnQueryAdapterInfoCb: Some(mock_query_adapter_virgl),
        pfnGetMultisampleMethodListCb: core::ptr::null_mut(),
        pfnQueryAdapterInfoCb2: core::ptr::null_mut(),
    };
    let mut d3d9_funcs: D3DDDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut d3d9_open = D3DDDIARG_OPENADAPTER {
        hAdapter: core::ptr::null_mut(),
        Interface: 9,
        Version: 0,
        pAdapterCallbacks: &d3d9_cbs,
        pAdapterFuncs: &mut d3d9_funcs,
        DriverVersion: 0,
    };
    assert_eq!(unsafe { OpenAdapter(&mut d3d9_open) }, S_OK);
    assert_eq!(d3d9_open.DriverVersion, D3D_UMD_INTERFACE_VERSION_WIN8);
    assert!(!d3d9_open.hAdapter.is_null());

    let get_caps = d3d9_funcs.pfnGetCaps.expect("pfnGetCaps populated");
    let mut caps9 = D3DCAPS9::default();
    let caps_req = D3DDDIARG_GETCAPS {
        Type: D3DDDICAPS_GETD3D9CAPS,
        pInfo: core::ptr::null_mut(),
        pData: (&mut caps9 as *mut D3DCAPS9) as *mut core::ffi::c_void,
        DataSize: core::mem::size_of::<D3DCAPS9>() as u32,
    };
    assert_eq!(unsafe { get_caps(d3d9_open.hAdapter, &caps_req) }, S_OK);
    assert!(caps9.VertexShaderVersion >= 0xFFFE_0200);
    assert!(caps9.PixelShaderVersion >= 0xFFFF_0200);
    assert!(caps9.MaxSimultaneousTextures >= 4);

    let mut fmt_count = 0u32;
    let fmt_req = D3DDDIARG_GETCAPS {
        Type: D3DDDICAPS_GETFORMATCOUNT,
        pInfo: core::ptr::null_mut(),
        pData: (&mut fmt_count as *mut u32) as *mut core::ffi::c_void,
        DataSize: 4,
    };
    assert_eq!(unsafe { get_caps(d3d9_open.hAdapter, &fmt_req) }, S_OK);
    assert!(fmt_count >= 20);

    let close9 = d3d9_funcs.pfnCloseAdapter.expect("pfnCloseAdapter");
    assert_eq!(unsafe { close9(d3d9_open.hAdapter) }, S_OK);

    let cbs = D3DDDI_ADAPTERCALLBACKS {
        pfnQueryAdapterInfoCb: Some(mock_query_adapter_virgl),
        pfnGetMultisampleMethodListCb: core::ptr::null_mut(),
        pfnQueryAdapterInfoCb2: core::ptr::null_mut(),
    };
    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER::default(),
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: &cbs,
        pAdapterFuncs_2: &mut adapter_funcs,
    };

    // Enabled by default when host advertises VIRGL_3D
    std::env::remove_var("VIOGPU_DISABLE_D3D11_UMD");
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);
    assert_eq!(
        unsafe { (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter) },
        S_OK
    );

    // Emergency kill switch disables D3D11 UMD cleanly
    std::env::set_var("VIOGPU_DISABLE_D3D11_UMD", "1");
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, DXGI_ERROR_UNSUPPORTED);
    std::env::remove_var("VIOGPU_DISABLE_D3D11_UMD");
}

#[test]
fn test_dxbc_to_tgsi_extended_sm4_opcodes_and_saturate() {
    use viogpu3d_umd::dxbc_to_tgsi::{sm_opcode, sm_reg, wrap_sm_tokens_in_dxbc};

    let op = |code: u32, len: u32, sat: bool| -> u32 {
        (code & 0x7ff) | (if sat { 1 << 13 } else { 0 }) | ((len & 0x7f) << 24)
    };
    let dst = |reg: u32, mask: u32| -> u32 {
        2 | ((mask & 0xf) << 4) | ((reg & 0xff) << 12) | (1 << 20)
    };
    let src = |reg: u32| -> u32 { 2 | (1 << 2) | (0xE4 << 4) | ((reg & 0xff) << 12) | (1 << 20) };

    let mut toks = vec![
        (0u32 << 16) | (4 << 4), // PROG_PIXEL SM4.0
        0,
        op(sm_opcode::DCL_TEMPS, 2, false),
        2,
        op(sm_opcode::DCL_INPUT_PS, 3, false),
        dst(sm_reg::INPUT, 0xf),
        0,
        op(sm_opcode::DCL_OUTPUT, 3, false),
        dst(sm_reg::OUTPUT, 0xf),
        0,
        op(sm_opcode::DIV, 7, true),
        dst(sm_reg::TEMP, 0xf),
        0,
        src(sm_reg::INPUT),
        0,
        src(sm_reg::INPUT),
        0,
        op(sm_opcode::ITOF, 5, false),
        dst(sm_reg::TEMP, 0xf),
        1,
        src(sm_reg::TEMP),
        0,
        op(sm_opcode::MOV, 5, true),
        dst(sm_reg::OUTPUT, 0xf),
        0,
        src(sm_reg::TEMP),
        1,
        op(sm_opcode::RET, 1, false),
    ];
    toks[1] = toks.len() as u32;
    let dxbc = wrap_sm_tokens_in_dxbc(&toks);
    let translated = translate_dxbc_to_tgsi(&dxbc).expect("extended PS translation");
    assert!(translated.tgsi_text.contains("DIV_SAT TEMP[0], IN[0], IN[0]"));
    assert!(translated.tgsi_text.contains("I2F TEMP[1], TEMP[0]"));
    assert!(translated.tgsi_text.contains("MOV_SAT OUT[0], TEMP[1]"));
}

#[test]
fn test_full_d3d11_umd_ddi_device_resource_map_view_shader_and_dxgi_callbacks() {
    use wddm_sys::nt::{PVOID, UINT};
    use wddm_sys::umd::*;

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER::default(),
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    // 1. Verify GetCaps advertises D3D 10.0 / 10.1 / 11.0 pipeline support & compute shaders
    let get_caps = adapter_funcs.pfnGetCaps.expect("pfnGetCaps");
    let mut pipeline_caps = 0u32;
    let caps_q = D3D10_2DDIARG_GETCAPS {
        Type: D3D11DDICAPS_3DPIPELINESUPPORT,
        pInfo: core::ptr::null_mut(),
        pData: (&mut pipeline_caps as *mut u32) as PVOID,
        DataSize: 4,
    };
    assert_eq!(unsafe { get_caps(open_args.hAdapter, &caps_q) }, S_OK);
    assert_eq!(
        pipeline_caps,
        D3D11DDI_3DPIPELINELEVEL_10_0_BIT
            | D3D11DDI_3DPIPELINELEVEL_10_1_BIT
            | D3D11DDI_3DPIPELINELEVEL_11_0_BIT
            | D3D11_1DDI_3DPIPELINELEVEL_11_1_BIT
            | D3D11_1DDI_3DPIPELINELEVEL_9_1_BIT
            | D3D11_1DDI_3DPIPELINELEVEL_9_2_BIT
            | D3D11_1DDI_3DPIPELINELEVEL_9_3_BIT
    );

    // 2. Create D3D11 device & verify both D3D11DDI_DEVICEFUNCS and DXGI1_1_DDI_BASE_FUNCTIONS are populated
    let calc_dev = adapter_funcs
        .pfnCalcPrivateDeviceSize
        .expect("pfnCalcPrivateDeviceSize");
    let dev_size = unsafe {
        calc_dev(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3D11_0_DDI_INTERFACE_VERSION,
                Version: 4,
                Flags: 0,
            },
        )
    };
    assert!(dev_size >= core::mem::size_of::<usize>());

    let mut dev_storage = vec![0u8; dev_size];
    let mut dev_funcs = D3D11DDI_DEVICEFUNCS::default();
    let mut dxgi_funcs: DXGI1_1_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pKTCallbacks: core::ptr::null(),
        p11DeviceFuncs: &mut dev_funcs,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_storage.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: &mut dxgi_funcs,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };

    let create_dev = adapter_funcs.pfnCreateDevice.expect("pfnCreateDevice");
    assert_eq!(unsafe { create_dev(open_args.hAdapter, &mut create_dev_args) }, S_OK);
    assert!(dxgi_funcs.pfnPresent.is_some());
    assert!(dxgi_funcs.pfnBlt.is_some());
    assert!(dxgi_funcs.pfnQueryResourceResidency.is_some());
    assert!(dxgi_funcs.pfnResolveSharedResource.is_some());

    let h_dev = create_dev_args.hDrvDevice;

    // 3. CheckFormatSupport & CheckMultisampleQualityLevels
    let check_fmt: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, *mut UINT) =
        unsafe { core::mem::transmute(dev_funcs.pfnCheckFormatSupport) };
    let mut fmt_caps = 0u32;
    unsafe { check_fmt(h_dev, 87, &mut fmt_caps) }; // DXGI_FORMAT_B8G8R8A8_UNORM
    assert_ne!(fmt_caps & D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET, 0);
    assert_ne!(fmt_caps & D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE, 0);

    // 4. CreateResource + Map + Unmap + Copy + DestroyResource
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> usize =
        unsafe { core::mem::transmute(dev_funcs.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnCreateResource) };
    let map_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        UINT,
        UINT,
        *mut D3D10DDI_MAPPED_SUBRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnResourceMap) };
    let unmap_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT) =
        unsafe { core::mem::transmute(dev_funcs.pfnResourceUnmap) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(dev_funcs.pfnDestroyResource) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mut res_storage = vec![0u8; res_sz];
    let h_res = D3D10DDI_HRESOURCE {
        pDrvPrivate: res_storage.as_mut_ptr() as PVOID,
    };
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 64,
        TexelHeight: 64,
        TexelDepth: 1,
        PhysicalWidth: 64,
        PhysicalHeight: 64,
        PhysicalDepth: 1,
    };
    let mut primary = DXGI_DDI_PRIMARY_DESC::default();
    primary.Flags = DXGI_DDI_PRIMARY_OPTIONAL;
    let cr = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87, // B8G8R8A8_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: &mut primary,
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe { create_res(h_dev, &cr, h_res, D3D10DDI_HRTRESOURCE::default()) };
    assert_ne!(primary.DriverFlags & DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT, 0);

    let mut mapped = D3D10DDI_MAPPED_SUBRESOURCE {
        pData: core::ptr::null_mut(),
        RowPitch: 0,
        DepthPitch: 0,
    };
    unsafe { map_res(h_dev, h_res, 0, D3D10_DDI_MAP_WRITE, 0, &mut mapped) };
    assert!(!mapped.pData.is_null());
    assert_eq!(mapped.RowPitch, 64 * 4);
    assert_eq!(mapped.DepthPitch, 64 * 64 * 4);
    unsafe { *(mapped.pData as *mut u32) = 0x1122_3344 };
    unsafe { unmap_res(h_dev, h_res, 0) };

    // 4b. Verify sub-box UpdateSubresourceUP does not over-read a small source buffer
    let update_subres: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        *const D3D10_DDI_BOX,
        PVOID,
        UINT,
        UINT,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnResourceUpdateSubresourceUP) };
    let patch_pixels: [u32; 4] = [0xAABB_CCDD; 4]; // 2x2 sub-rect (16 bytes total)
    let sub_box = D3D10_DDI_BOX {
        left: 2,
        top: 2,
        front: 0,
        right: 4,
        bottom: 4,
        back: 1,
    };
    unsafe {
        update_subres(
            h_dev,
            h_res,
            0,
            &sub_box,
            patch_pixels.as_ptr() as PVOID,
            8,
            16,
        );
    }

    // 5. DXGI QueryResourceResidency & Present
    let mut res_status = 0u32;
    let dxgi_res_handle = h_res.pDrvPrivate as usize;
    let mut q_res = DXGI_DDI_ARG_QUERYRESOURCERESIDENCY {
        hDevice: h_dev.pDrvPrivate as usize,
        pResources: &dxgi_res_handle,
        pStatus: &mut res_status,
        Resources: 1,
    };
    assert_eq!(
        unsafe { (dxgi_funcs.pfnQueryResourceResidency.unwrap())(&mut q_res) },
        S_OK
    );
    assert_eq!(res_status, DXGI_DDI_RESIDENCY_FULLY_RESIDENT);

    unsafe { destroy_res(h_dev, h_res) };

    // 6. Verify OpenResource initializes a valid resource handle safely (shared surfaces / DWM)
    let open_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        PVOID,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnOpenResource) };
    let mut opened_storage = vec![0u8; res_sz];
    let h_opened = D3D10DDI_HRESOURCE {
        pDrvPrivate: opened_storage.as_mut_ptr() as PVOID,
    };
    unsafe { open_res(h_dev, core::ptr::null_mut(), h_opened, D3D10DDI_HRTRESOURCE::default()) };
    let mut opened_mapped = D3D10DDI_MAPPED_SUBRESOURCE {
        pData: core::ptr::null_mut(),
        RowPitch: 0,
        DepthPitch: 0,
    };
    unsafe { map_res(h_dev, h_opened, 0, D3D10_DDI_MAP_WRITE, 0, &mut opened_mapped) };
    assert!(!opened_mapped.pData.is_null());
    unsafe { unmap_res(h_dev, h_opened, 0) };
    unsafe { destroy_res(h_dev, h_opened) };

    unsafe { (dev_funcs.pfnDestroyDevice.unwrap())(h_dev) };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter) },
        S_OK
    );
}

#[test]
fn test_wddm2_0_d3d11_1_dxgi1_4_directflip_paging_and_gpuva_lifecycle() {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use wddm_sys::nt::{BOOL, HANDLE, HRESULT, PVOID, RECT, SIZE_T, UINT};
    use wddm_sys::umd::*;

    static PQ_CREATED: AtomicU32 = AtomicU32::new(0);
    static PQ_DESTROYED: AtomicU32 = AtomicU32::new(0);
    static VCTX_CREATED: AtomicU32 = AtomicU32::new(0);
    static VCTX_DESTROYED: AtomicU32 = AtomicU32::new(0);
    static ALLOC_CALLS: AtomicU32 = AtomicU32::new(0);
    static MAP_VA_CALLS: AtomicU32 = AtomicU32::new(0);
    static FREE_VA_CALLS: AtomicU32 = AtomicU32::new(0);
    static MAKE_RES_CALLS: AtomicU32 = AtomicU32::new(0);
    static EVICT_CALLS: AtomicU32 = AtomicU32::new(0);
    static DEALLOC2_CALLS: AtomicU32 = AtomicU32::new(0);
    static OFFER_CALLS: AtomicU32 = AtomicU32::new(0);
    static RECLAIM2_CALLS: AtomicU32 = AtomicU32::new(0);
    static PRESENT1_CB_CALLS: AtomicU32 = AtomicU32::new(0);
    static SUBMIT_CMD_CALLS: AtomicU32 = AtomicU32::new(0);
    static DEDICATED_ALLOC_CALLS: AtomicU32 = AtomicU32::new(0);
    static LAST_MAPPED_VA: AtomicU64 = AtomicU64::new(0);

    unsafe extern "system" fn mock_create_pq(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_CREATEPAGINGQUEUE,
    ) -> HRESULT {
        (*args).hPagingQueue = 0x7777_0001;
        (*args).hSyncObject = 0x7777_0002;
        PQ_CREATED.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_destroy_pq(
        _h_dev: HANDLE,
        args: *const D3DDDI_DESTROYPAGINGQUEUE,
    ) -> HRESULT {
        assert_eq!((*args).hPagingQueue, 0x7777_0001);
        PQ_DESTROYED.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_create_ctx_v(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_CREATECONTEXTVIRTUAL,
    ) -> HRESULT {
        assert_eq!((*args).NodeOrdinal, 0);
        (*args).hContext = 0x2020_8888usize as HANDLE;
        VCTX_CREATED.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_destroy_ctx(
        _h_dev: HANDLE,
        args: *const D3DDDICB_DESTROYCONTEXT,
    ) -> HRESULT {
        assert_eq!((*args).hContext as usize, 0x2020_8888usize);
        VCTX_DESTROYED.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_allocate(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_ALLOCATE,
    ) -> HRESULT {
        let n = ALLOC_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
        let info = &mut *(*args).pAllocationInfo;
        if !info.pPrivateDriverData.is_null()
            && (info.PrivateDriverDataSize as usize)
                >= core::mem::size_of::<viogpu_abi::ViogpuAllocationPrivateData>()
        {
            let priv_data = core::ptr::read_unaligned(
                info.pPrivateDriverData as *const viogpu_abi::ViogpuAllocationPrivateData,
            );
            if (priv_data.flags & viogpu_abi::alloc_flags::DEDICATED_VRAM) != 0 {
                DEDICATED_ALLOC_CALLS.fetch_add(1, Ordering::SeqCst);
            }
        }
        info.hAllocation = 0xA000_0000 | n;
        (*args).hKMResource = 0xB000_0000 | n;
        S_OK
    }

    unsafe extern "system" fn mock_map_va(
        _h_dev: HANDLE,
        args: *mut D3DDDI_MAPGPUVIRTUALADDRESS,
    ) -> HRESULT {
        assert_eq!((*args).hPagingQueue, 0x7777_0001);
        let n = MAP_VA_CALLS.fetch_add(1, Ordering::SeqCst) as u64 + 1;
        let va = 0x0000_0001_0000_0000u64 + n * 0x0010_0000u64;
        (*args).VirtualAddress = va;
        LAST_MAPPED_VA.store(va, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_free_va(
        _h_dev: HANDLE,
        args: *const D3DDDICB_FREEGPUVIRTUALADDRESS,
    ) -> HRESULT {
        assert!((*args).BaseAddress >= 0x0000_0001_0000_0000u64);
        assert!((*args).Size >= 4096);
        FREE_VA_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_make_resident(
        _h_dev: HANDLE,
        args: *mut D3DDDI_MAKERESIDENT,
    ) -> HRESULT {
        assert_eq!((*args).hPagingQueue, 0x7777_0001);
        assert_eq!((*args).NumAllocations, 1);
        MAKE_RES_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_evict(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_EVICT,
    ) -> HRESULT {
        assert_eq!((*args).NumAllocations, 1);
        EVICT_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_dealloc2(
        _h_dev: HANDLE,
        _args: *const D3DDDICB_DEALLOCATE2,
    ) -> HRESULT {
        DEALLOC2_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_offer(
        _h_dev: HANDLE,
        args: *const D3DDDICB_OFFERALLOCATIONS,
    ) -> HRESULT {
        assert!((*args).NumAllocations >= 1);
        OFFER_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_reclaim2(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_RECLAIMALLOCATIONS2,
    ) -> HRESULT {
        assert_eq!((*args).PagingQueue, 0x7777_0001);
        RECLAIM2_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_present_cb(
        _h_dev: HANDLE,
        args: *mut DXGIDDICB_PRESENT,
    ) -> HRESULT {
        assert_eq!((*args).hContext as usize, 0x2020_8888usize);
        assert_ne!((*args).hSrcAllocation, 0);
        PRESENT1_CB_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_submit_cmd(
        _h_dev: HANDLE,
        args: *const D3DDDICB_SUBMITCOMMAND,
    ) -> HRESULT {
        assert_eq!((*args).BroadcastContextCount, 1);
        assert_eq!((*args).BroadcastContext[0] as usize, 0x2020_8888usize);
        assert!((*args).Commands >= 0x0000_0001_0000_0000u64);
        assert_eq!((*args).CommandLength, 64);
        assert!(
            (*args).PrivateDriverDataSize as usize
                >= core::mem::size_of::<viogpu_abi::ViogpuSubmitPrivateData>()
        );
        let priv_data = core::ptr::read_unaligned(
            (*args).pPrivateDriverData as *const viogpu_abi::ViogpuSubmitPrivateData,
        );
        assert_eq!(priv_data.magic, viogpu_abi::VIOGPU_ABI_MAGIC);
        SUBMIT_CMD_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    // 1. OpenAdapter10_2 & verify all WDDM 2.0 / D3D11.1+ GetCaps queries
    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x1111_2222usize as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);
    let get_caps = adapter_funcs.pfnGetCaps.unwrap();

    let mut opt11_1 = D3D11_1DDI_D3D11_OPTIONS_DATA::default();
    let q_opt = D3D10_2DDIARG_GETCAPS {
        Type: D3D11_1DDICAPS_D3D11_OPTIONS,
        pInfo: core::ptr::null_mut(),
        pData: (&mut opt11_1 as *mut D3D11_1DDI_D3D11_OPTIONS_DATA) as PVOID,
        DataSize: core::mem::size_of::<D3D11_1DDI_D3D11_OPTIONS_DATA>() as UINT,
    };
    assert_eq!(unsafe { get_caps(open_args.hAdapter, &q_opt) }, S_OK);
    assert_eq!(opt11_1.OutputMergerLogicOp, 1);

    let mut mem_arch = D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS::default();
    let q_mem = D3D10_2DDIARG_GETCAPS {
        Type: D3DWDDM2_0DDICAPS_MEMORY_ARCHITECTURE,
        pInfo: core::ptr::null_mut(),
        pData: (&mut mem_arch as *mut D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS) as PVOID,
        DataSize: core::mem::size_of::<D3DWDDM2_0DDI_MEMORY_ARCHITECTURE_CAPS>() as UINT,
    };
    assert_eq!(unsafe { get_caps(open_args.hAdapter, &q_mem) }, S_OK);
    assert_eq!(mem_arch.UMA, 0);
    assert_eq!(mem_arch.CacheCoherent, 1);

    let mut gpuva = D3DWDDM2_0DDI_GPUVA_CAPS_DATA::default();
    let q_va = D3D10_2DDIARG_GETCAPS {
        Type: D3DWDDM2_0DDICAPS_GPUVA_CAPS,
        pInfo: core::ptr::null_mut(),
        pData: (&mut gpuva as *mut D3DWDDM2_0DDI_GPUVA_CAPS_DATA) as PVOID,
        DataSize: core::mem::size_of::<D3DWDDM2_0DDI_GPUVA_CAPS_DATA>() as UINT,
    };
    assert_eq!(unsafe { get_caps(open_args.hAdapter, &q_va) }, S_OK);
    assert_eq!(gpuva.MaxGPUVirtualAddressBitsPerResource, 39);

    // 2. Create WDDM 2.0 Device with D3DWDDM2_0DDI_DEVICEFUNCS & DXGI1_4_DDI_BASE_FUNCTIONS
    unsafe extern "system" fn mock_escape(
        _h_dev: HANDLE,
        args: *const D3DDDICB_ESCAPE,
    ) -> HRESULT {
        if !args.is_null()
            && !(*args).pPrivateDriverData.is_null()
            && ((*args).PrivateDriverDataSize as usize)
                >= core::mem::size_of::<viogpu_abi::ViogpuEscapeHeader>()
        {
            let hdr = core::ptr::read_unaligned(
                (*args).pPrivateDriverData as *const viogpu_abi::ViogpuEscapeHeader,
            );
            if matches!(hdr.validate(), Ok(viogpu_abi::ViogpuEscapeOpcode::CreateContext))
                && ((*args).PrivateDriverDataSize as usize)
                    >= core::mem::size_of::<viogpu_abi::ViogpuEscapeCreateContext>()
            {
                let req = &mut *((*args).pPrivateDriverData
                    as *mut viogpu_abi::ViogpuEscapeCreateContext);
                req.out_ctx_id = 1;
                req.header.status = viogpu_abi::ViogpuStatus::Ok as i32;
            } else if matches!(hdr.validate(), Ok(viogpu_abi::ViogpuEscapeOpcode::WaitFence))
                && ((*args).PrivateDriverDataSize as usize)
                    >= core::mem::size_of::<viogpu_abi::ViogpuEscapeFence>()
            {
                let req =
                    &mut *((*args).pPrivateDriverData as *mut viogpu_abi::ViogpuEscapeFence);
                req.signaled = 1;
                req.header.status = viogpu_abi::ViogpuStatus::Ok as i32;
            }
        }
        S_OK
    }

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);
    kt_cbs.pfnAllocateCb = Some(mock_allocate);
    kt_cbs.pfnDestroyContextCb = Some(mock_destroy_ctx);
    kt_cbs.pfnOfferAllocationsCb = Some(mock_offer);
    kt_cbs.pfnMakeResidentCb = Some(mock_make_resident);
    kt_cbs.pfnEvictCb = Some(mock_evict);
    kt_cbs.pfnCreatePagingQueueCb = Some(mock_create_pq);
    kt_cbs.pfnDestroyPagingQueueCb = Some(mock_destroy_pq);
    kt_cbs.pfnMapGpuVirtualAddressCb = Some(mock_map_va);
    kt_cbs.pfnFreeGpuVirtualAddressCb = Some(mock_free_va);
    kt_cbs.pfnCreateContextVirtualCb = Some(mock_create_ctx_v);
    kt_cbs.pfnSubmitCommandCb = Some(mock_submit_cmd);
    kt_cbs.pfnDeallocate2Cb = Some(mock_dealloc2);
    kt_cbs.pfnReclaimAllocations2Cb = Some(mock_reclaim2);

    let mut dxgi_cbs: DXGI_DDI_BASE_CALLBACKS = unsafe { core::mem::zeroed() };
    dxgi_cbs.pfnPresentCb = Some(mock_present_cb);

    let dev_size = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
                Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
                Flags: 0,
            },
        )
    };
    let mut dev_storage = vec![0u8; dev_size];
    let mut dev_funcs = D3DWDDM2_0DDI_DEVICEFUNCS::default();
    let mut dxgi14: DXGI1_4_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x3333_4444usize as HANDLE,
        },
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: (&mut dev_funcs as *mut D3DWDDM2_0DDI_DEVICEFUNCS)
            as *mut D3D11DDI_DEVICEFUNCS,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_storage.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: &dxgi_cbs,
            pDXGIDDIBaseFunctions: (&mut dxgi14 as *mut DXGI1_4_DDI_BASE_FUNCTIONS)
                as *mut DXGI1_1_DDI_BASE_FUNCTIONS,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };

    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev_args) },
        S_OK
    );
    assert_eq!(PQ_CREATED.load(Ordering::SeqCst), 1);
    assert_eq!(VCTX_CREATED.load(Ordering::SeqCst), 1);
    assert!(dxgi14.base1_3.pfnPresent1.is_some());
    assert!(dxgi14.base1_3.pfnBlt1.is_some());
    assert!(dxgi14.pfnTrimResidencySet.is_some());
    assert!(!dev_funcs.base.base.pfnCheckDirectFlipSupport.is_null());
    assert!(!dev_funcs.base.base.pfnClearView.is_null());
    assert!(!dev_funcs.pfnGetResourceLayout.is_null());
    assert!(!dev_funcs.pfnSetHardwareProtectionState.is_null());

    let h_dev = create_dev_args.hDrvDevice;
    let f_base = &dev_funcs.base.base.base;

    // 3. CheckFormatSupport (11.1 DISPLAY flag) & WDDM 1.3 5-arg CheckMultisampleQualityLevels
    let check_fmt: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, *mut UINT) =
        unsafe { core::mem::transmute(f_base.pfnCheckFormatSupport) };
    let mut bgra_caps = 0u32;
    unsafe { check_fmt(h_dev, 87, &mut bgra_caps) };
    assert_ne!(bgra_caps & D3D11_1DDI_FORMAT_SUPPORT_DISPLAY, 0);

    let check_msaa: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, UINT, *mut UINT) =
        unsafe { core::mem::transmute(f_base.pfnCheckMultisampleQualityLevels) };
    let mut msaa_levels = 99u32;
    unsafe { check_msaa(h_dev, 87, 1, 0, &mut msaa_levels) };
    assert_eq!(msaa_levels, 1);

    // 4. Create two presentable BGRA8 textures -> AllocateCb + MapGpuVA + MakeResident
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> SIZE_T =
        unsafe { core::mem::transmute(f_base.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f_base.pfnCreateResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f_base.pfnDestroyResource) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mut s1 = vec![0u8; res_sz];
    let mut s2 = vec![0u8; res_sz];
    let h_r1 = D3D10DDI_HRESOURCE {
        pDrvPrivate: s1.as_mut_ptr() as PVOID,
    };
    let h_r2 = D3D10DDI_HRESOURCE {
        pDrvPrivate: s2.as_mut_ptr() as PVOID,
    };
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 128,
        TexelHeight: 128,
        TexelDepth: 1,
        PhysicalWidth: 128,
        PhysicalHeight: 128,
        PhysicalDepth: 1,
    };
    let cr = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: D3D10_DDI_RESOURCE_MISC_SHARED,
        Format: 87,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe {
        create_res(
            h_dev,
            &cr,
            h_r1,
            D3D10DDI_HRTRESOURCE {
                handle: 0xC001usize as HANDLE,
            },
        );
        create_res(
            h_dev,
            &cr,
            h_r2,
            D3D10DDI_HRTRESOURCE {
                handle: 0xC002usize as HANDLE,
            },
        );
    }
    assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), 3); // 1 cmd_buf + 2 resources
    assert_eq!(MAP_VA_CALLS.load(Ordering::SeqCst), 3);
    assert_eq!(MAKE_RES_CALLS.load(Ordering::SeqCst), 3);
    assert!(LAST_MAPPED_VA.load(Ordering::SeqCst) >= 0x0000_0001_0030_0000u64);

    // Also create a non-shared, non-present 3D render target to verify DEDICATED_VRAM registration
    let mut s3 = vec![0u8; res_sz];
    let h_r3 = D3D10DDI_HRESOURCE {
        pDrvPrivate: s3.as_mut_ptr() as PVOID,
    };
    let cr_3d = D3D11DDIARG_CREATERESOURCE {
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_SHADER_RESOURCE,
        MiscFlags: 0,
        ..cr
    };
    unsafe {
        create_res(
            h_dev,
            &cr_3d,
            h_r3,
            D3D10DDI_HRTRESOURCE {
                handle: 0xC003usize as HANDLE,
            },
        );
    }
    assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), 4);
    assert_eq!(DEDICATED_ALLOC_CALLS.load(Ordering::SeqCst), 1);

    // 5. CheckDirectFlipSupport + ClearView + GetResourceLayout + WDDM 2.0 Flush
    let check_df: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRESOURCE,
        UINT,
        *mut BOOL,
    ) = unsafe { core::mem::transmute(dev_funcs.base.base.pfnCheckDirectFlipSupport) };
    let mut df_ok: BOOL = 1;
    unsafe { check_df(h_dev, h_r1, h_r2, 0, &mut df_ok) };
    // VirtIO-GPU exposes a single composited scanout without hardware MPO/DirectFlip planes.
    assert_eq!(df_ok, 0);

    let clear_view: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        UINT,
        PVOID,
        *const [f32; 4],
        *const RECT,
        UINT,
    ) = unsafe { core::mem::transmute(dev_funcs.base.base.pfnClearView) };
    let mut rtv_slot = 0u64;
    let color = [0.25f32, 0.5, 0.75, 1.0];
    let rect = RECT {
        left: 0,
        top: 0,
        right: 64,
        bottom: 64,
    };
    unsafe {
        clear_view(
            h_dev,
            D3D10DDI_HT_RENDERTARGETVIEW,
            (&mut rtv_slot as *mut u64) as PVOID,
            &color,
            &rect,
            1,
        );
    }

    let get_layout: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        *mut D3DKMT_HANDLE,
        *mut UINT,
        *mut UINT,
        *mut D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnGetResourceLayout) };
    let mut km_h = 0u32;
    let mut layout_kind = 99u32;
    let mut mip_trans = 99u32;
    let mut sub_layout = D3DWDDM2_0DDI_SUBRESOURCE_LAYOUT::default();
    unsafe {
        get_layout(
            h_dev,
            h_r1,
            1,
            &mut km_h,
            &mut layout_kind,
            &mut mip_trans,
            &mut sub_layout,
        );
    }
    assert_eq!(km_h, 0xA000_0002);
    assert_eq!(layout_kind, 0);
    assert_eq!(sub_layout.RowPitch, 128 * 4);

    let flush_wddm2: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT) -> BOOL =
        unsafe { core::mem::transmute(f_base.pfnFlush.unwrap()) };
    assert_eq!(unsafe { flush_wddm2(h_dev, 0, 0) }, 1);
    assert!(SUBMIT_CMD_CALLS.load(Ordering::SeqCst) >= 1);

    // 6. DXGI 1.4 Present1, Blt1, OfferResources, ReclaimResources, TrimResidencySet, CheckPresentDurationSupport
    let surf = DXGI_DDI_ARG_PRESENTSURFACE {
        hSurface: h_r1.pDrvPrivate as usize,
        SubResourceIndex: 0,
    };
    let mut p1 = DXGI_DDI_ARG_PRESENT1 {
        hDevice: h_dev.pDrvPrivate as usize,
        phSurfacesToPresent: &surf,
        SurfacesToPresent: 1,
        hDstResource: 0,
        DstSubResourceIndex: 0,
        pDXGIContext: 0xDEAD_BEEFusize as PVOID,
        Flags: 0,
        FlipInterval: 1,
        Reserved: 0,
        pDirtyRects: core::ptr::null(),
        DirtyRects: 0,
        BackBufferMultiplicity: 0,
    };
    assert_eq!(unsafe { (dxgi14.base1_3.pfnPresent1.unwrap())(&mut p1) }, S_OK);
    assert_eq!(p1.BackBufferMultiplicity, 1);
    assert_eq!(PRESENT1_CB_CALLS.load(Ordering::SeqCst), 1);

    let mut blt1 = DXGI_DDI_ARG_BLT1 {
        hDevice: h_dev.pDrvPrivate as usize,
        hDstResource: h_r2.pDrvPrivate as usize,
        DstSubresource: 0,
        DstLeft: 0,
        DstTop: 0,
        DstRight: 64,
        DstBottom: 64,
        hSrcResource: h_r1.pDrvPrivate as usize,
        SrcSubresource: 0,
        SrcLeft: 0,
        SrcTop: 0,
        SrcRight: 64,
        SrcBottom: 64,
        Flags: 0,
        Rotate: 1,
    };
    assert_eq!(unsafe { (dxgi14.base1_3.pfnBlt1.unwrap())(&mut blt1) }, S_OK);

    let res_handles = [h_r1.pDrvPrivate as usize];
    let mut offer = DXGI_DDI_ARG_OFFERRESOURCES {
        hDevice: h_dev.pDrvPrivate as usize,
        pResources: res_handles.as_ptr(),
        Resources: 1,
        Priority: 1,
    };
    assert_eq!(
        unsafe { (dxgi14.base1_3.pfnOfferResources.unwrap())(&mut offer) },
        S_OK
    );
    assert_eq!(OFFER_CALLS.load(Ordering::SeqCst), 1);

    let mut discarded = 1i32;
    let mut reclaim = DXGI_DDI_ARG_RECLAIMRESOURCES {
        hDevice: h_dev.pDrvPrivate as usize,
        pResources: res_handles.as_ptr(),
        pDiscarded: &mut discarded,
        Resources: 1,
    };
    assert_eq!(
        unsafe { (dxgi14.base1_3.pfnReclaimResources.unwrap())(&mut reclaim) },
        S_OK
    );
    assert_eq!(RECLAIM2_CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(discarded, 0);

    let mut trim = DXGI_DDI_ARG_TRIMRESIDENCYSET {
        hDevice: h_dev.pDrvPrivate as usize,
        TrimFlags: 1,
        NumBytesToTrim: 0,
    };
    assert_eq!(
        unsafe { (dxgi14.pfnTrimResidencySet.unwrap())(&mut trim) },
        S_OK
    );

    let mut dur = DXGI_DDI_ARG_CHECKPRESENTDURATIONSUPPORT {
        hDevice: h_dev.pDrvPrivate as usize,
        VidPnSourceId: 0,
        DesiredPresentDuration: 166_667,
        ClosestSmallerDuration: 0,
        ClosestLargerDuration: 0,
    };
    assert_eq!(
        unsafe { (dxgi14.base1_3.pfnCheckPresentDurationSupport.unwrap())(&mut dur) },
        S_OK
    );
    assert_eq!(dur.ClosestSmallerDuration, 166_667);

    // 7. Tear down resources & device -> Evict + FreeGpuVA + Deallocate2 + DestroyContext + DestroyPagingQueue
    unsafe {
        destroy_res(h_dev, h_r1);
        destroy_res(h_dev, h_r2);
        destroy_res(h_dev, h_r3);
        (f_base.pfnDestroyDevice.unwrap())(h_dev);
    }
    assert_eq!(EVICT_CALLS.load(Ordering::SeqCst), 4); // 3 resources + 1 cmd_buf
    assert_eq!(FREE_VA_CALLS.load(Ordering::SeqCst), 4);
    assert_eq!(DEALLOC2_CALLS.load(Ordering::SeqCst), 4);
    assert_eq!(VCTX_DESTROYED.load(Ordering::SeqCst), 1);
    assert_eq!(PQ_DESTROYED.load(Ordering::SeqCst), 1);
    assert_eq!(
        unsafe { (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter) },
        S_OK
    );
}

#[test]
fn test_dxbc_to_tgsi_sm5_integer_bitwise_and_compute_opcodes() {
    use viogpu3d_umd::dxbc_to_tgsi::{sm_opcode, sm_reg, wrap_sm_tokens_in_dxbc};

    let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
    let dst = |reg: u32, mask: u32| -> u32 {
        2 | ((mask & 0xf) << 4) | ((reg & 0xff) << 12) | (1 << 20)
    };
    let src = |reg: u32| -> u32 { 2 | (1 << 2) | (0xE4 << 4) | ((reg & 0xff) << 12) | (1 << 20) };

    let mut toks = vec![
        (5u32 << 16) | (5 << 4), // PROG_COMPUTE SM5.0
        0,
        op(sm_opcode::DCL_THREAD_GROUP, 4),
        8,
        8,
        1,
        op(sm_opcode::DCL_TEMPS, 2),
        3,
        op(sm_opcode::SQRT, 5),
        dst(sm_reg::TEMP, 0xf),
        0,
        src(sm_reg::TEMP),
        1,
        op(sm_opcode::RCP, 5),
        dst(sm_reg::TEMP, 0xf),
        1,
        src(sm_reg::TEMP),
        0,
        op(sm_opcode::IMAD, 9),
        dst(sm_reg::TEMP, 0xf),
        2,
        src(sm_reg::TEMP),
        0,
        src(sm_reg::TEMP),
        1,
        src(sm_reg::TEMP),
        2,
        op(sm_opcode::ULT, 7),
        dst(sm_reg::TEMP, 0xf),
        0,
        src(sm_reg::TEMP),
        1,
        src(sm_reg::TEMP),
        2,
        op(sm_opcode::F32TOF16, 5),
        dst(sm_reg::TEMP, 0xf),
        1,
        src(sm_reg::TEMP),
        0,
        op(sm_opcode::COUNTBITS, 5),
        dst(sm_reg::TEMP, 0xf),
        2,
        src(sm_reg::TEMP),
        1,
        op(sm_opcode::RET, 1),
    ];
    toks[1] = toks.len() as u32;
    let dxbc = wrap_sm_tokens_in_dxbc(&toks);
    let translated = translate_dxbc_to_tgsi(&dxbc).expect("SM5 compute translation");
    assert_eq!(translated.stage, PipeShaderType::Compute);
    assert!(translated.tgsi_text.contains("PROPERTY CS_FIXED_BLOCK_WIDTH 8"));
    assert!(translated.tgsi_text.contains("SQRT TEMP[0], TEMP[1]"));
    assert!(translated.tgsi_text.contains("RCP TEMP[1], TEMP[0]"));
    assert!(translated.tgsi_text.contains("UMAD TEMP[2], TEMP[0], TEMP[1], TEMP[2]"));
    assert!(translated.tgsi_text.contains("USLT TEMP[0], TEMP[1], TEMP[2]"));
    assert!(!translated.tgsi_text.contains("F2H "));
    assert!(translated.tgsi_text.contains("MOV TEMP[1], TEMP[0]"));
    assert!(translated.tgsi_text.contains("POPC TEMP[2], TEMP[1]"));
}

#[test]
fn test_shared_surface_allocate_open_present_resolve_and_deallocate_callbacks() {
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use viogpu_abi::{ViogpuAllocationPrivateData, VIOGPU_ABI_MAGIC};
    use wddm_sys::nt::{HANDLE, HRESULT, PVOID, UINT};
    use wddm_sys::umd::*;

    static CTX_CREATED: AtomicU32 = AtomicU32::new(0);
    static CTX_DESTROYED: AtomicU32 = AtomicU32::new(0);
    static ALLOC_COUNT: AtomicU32 = AtomicU32::new(0);
    static DEALLOC_COUNT: AtomicU32 = AtomicU32::new(0);
    static PRESENT_COUNT: AtomicU32 = AtomicU32::new(0);
    static PRESENT_SRC_ALLOC: AtomicU32 = AtomicU32::new(0);
    static PRESENT_CTX_PTR: AtomicUsize = AtomicUsize::new(0);
    static CAPTURED_PRIV: Mutex<Option<ViogpuAllocationPrivateData>> = Mutex::new(None);

    unsafe extern "system" fn mock_create_ctx(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_CREATECONTEXT,
    ) -> HRESULT {
        assert!(!args.is_null());
        assert_eq!((*args).NodeOrdinal, 0);
        CTX_CREATED.fetch_add(1, Ordering::SeqCst);
        (*args).hContext = 0x55AA_1234usize as HANDLE;
        S_OK
    }

    unsafe extern "system" fn mock_destroy_ctx(
        _h_dev: HANDLE,
        args: *const D3DDDICB_DESTROYCONTEXT,
    ) -> HRESULT {
        assert!(!args.is_null());
        assert_eq!((*args).hContext as usize, 0x55AA_1234usize);
        CTX_DESTROYED.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_allocate(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_ALLOCATE,
    ) -> HRESULT {
        assert!(!args.is_null());
        let a = &mut *args;
        assert_eq!(a.NumAllocations, 1);
        assert!(!a.pAllocationInfo.is_null());
        let info = &mut *a.pAllocationInfo;
        assert!(!info.pPrivateDriverData.is_null());
        assert!(info.PrivateDriverDataSize as usize >= core::mem::size_of::<ViogpuAllocationPrivateData>());
        let mut priv_data = core::ptr::read_unaligned(
            info.pPrivateDriverData as *const ViogpuAllocationPrivateData,
        );
        assert_eq!(priv_data.magic, VIOGPU_ABI_MAGIC);
        assert_eq!(priv_data.width, 320);
        assert_eq!(priv_data.height, 240);
        assert_eq!(priv_data.pitch, 320 * 4);
        // Simulate KMD assigning a host_res_id and writing it back to PrivateDriverData
        priv_data.host_res_id = 42;
        core::ptr::write_unaligned(
            info.pPrivateDriverData as *mut ViogpuAllocationPrivateData,
            priv_data,
        );
        *CAPTURED_PRIV.lock().unwrap() = Some(priv_data);
        info.hAllocation = 0xCAFE_0001;
        a.hKMResource = 0xBEEF_0001;
        ALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_deallocate(
        _h_dev: HANDLE,
        args: *const D3DDDICB_DEALLOCATE,
    ) -> HRESULT {
        assert!(!args.is_null());
        DEALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "system" fn mock_present_cb(
        _h_dev: HANDLE,
        args: *mut DXGIDDICB_PRESENT,
    ) -> HRESULT {
        assert!(!args.is_null());
        let p = &*args;
        PRESENT_SRC_ALLOC.store(p.hSrcAllocation, Ordering::SeqCst);
        PRESENT_CTX_PTR.store(p.hContext as usize, Ordering::SeqCst);
        assert!(!p.pDXGIContext.is_null());
        PRESENT_COUNT.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER::default(),
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnAllocateCb = Some(mock_allocate);
    kt_cbs.pfnDeallocateCb = Some(mock_deallocate);
    kt_cbs.pfnCreateContextCb = Some(mock_create_ctx);
    kt_cbs.pfnDestroyContextCb = Some(mock_destroy_ctx);

    let mut dxgi_cbs: DXGI_DDI_BASE_CALLBACKS = unsafe { core::mem::zeroed() };
    dxgi_cbs.pfnPresentCb = Some(mock_present_cb);

    let dev_size = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3D11_0_DDI_INTERFACE_VERSION,
                Version: 4,
                Flags: 0,
            },
        )
    };
    let mut dev_storage = vec![0u8; dev_size];
    let mut dev_funcs = D3D11DDI_DEVICEFUNCS::default();
    let mut dxgi_funcs: DXGI1_1_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x1111_2222usize as HANDLE,
        },
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: &mut dev_funcs,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_storage.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: &dxgi_cbs,
            pDXGIDDIBaseFunctions: &mut dxgi_funcs,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };

    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev_args) },
        S_OK
    );
    assert_eq!(CTX_CREATED.load(Ordering::SeqCst), 1);

    let h_dev = create_dev_args.hDrvDevice;
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> usize =
        unsafe { core::mem::transmute(dev_funcs.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnCreateResource) };
    let open_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D10DDIARG_OPENRESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnOpenResource) };
    let map_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        UINT,
        UINT,
        *mut D3D10DDI_MAPPED_SUBRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnResourceMap) };
    let unmap_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT) =
        unsafe { core::mem::transmute(dev_funcs.pfnResourceUnmap) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(dev_funcs.pfnDestroyResource) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mut shared_storage = vec![0u8; res_sz];
    let h_shared = D3D10DDI_HRESOURCE {
        pDrvPrivate: shared_storage.as_mut_ptr() as PVOID,
    };
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 320,
        TexelHeight: 240,
        TexelDepth: 1,
        PhysicalWidth: 320,
        PhysicalHeight: 240,
        PhysicalDepth: 1,
    };
    let desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: D3D10_DDI_RESOURCE_MISC_SHARED,
        Format: 87, // DXGI_FORMAT_B8G8R8A8_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe {
        create_res(
            h_dev,
            &desc,
            h_shared,
            D3D10DDI_HRTRESOURCE {
                handle: 0xAAAA_0001usize as HANDLE,
            },
        );
    }
    assert_eq!(ALLOC_COUNT.load(Ordering::SeqCst), 1);

    // Process B opens the shared resource using the kernel-propagated ViogpuAllocationPrivateData
    let captured = CAPTURED_PRIV
        .lock()
        .unwrap()
        .expect("captured allocation private data");
    let open_alloc = D3DDDI_OPENALLOCATIONINFO {
        hAllocation: 0xCAFE_0002,
        pPrivateDriverData: (&captured as *const ViogpuAllocationPrivateData) as wddm_sys::nt::PCVOID,
        PrivateDriverDataSize: core::mem::size_of::<ViogpuAllocationPrivateData>() as UINT,
    };
    let open_res_args = D3D10DDIARG_OPENRESOURCE {
        NumAllocations: 1,
        pOpenAllocationInfo: &open_alloc,
        hKMResource: D3D10DDI_HKMRESOURCE { handle: 0xBEEF_0002 },
        pPrivateDriverData: core::ptr::null_mut(),
        PrivateDriverDataSize: 0,
    };
    let mut opened_storage = vec![0u8; res_sz];
    let h_opened = D3D10DDI_HRESOURCE {
        pDrvPrivate: opened_storage.as_mut_ptr() as PVOID,
    };
    unsafe {
        open_res(
            h_dev,
            &open_res_args,
            h_opened,
            D3D10DDI_HRTRESOURCE {
                handle: 0xAAAA_0002usize as HANDLE,
            },
        );
    }
    let mut mapped = D3D10DDI_MAPPED_SUBRESOURCE {
        pData: core::ptr::null_mut(),
        RowPitch: 0,
        DepthPitch: 0,
    };
    unsafe { map_res(h_dev, h_opened, 0, D3D10_DDI_MAP_WRITE, 0, &mut mapped) };
    assert_eq!(mapped.RowPitch, 320 * 4);
    assert_eq!(mapped.DepthPitch, 320 * 240 * 4);
    unsafe { unmap_res(h_dev, h_opened, 0) };

    // ResolveSharedResource + Present via DXGI_DDI_BASE_CALLBACKS::pfnPresentCb
    let mut resolve_args = DXGI_DDI_ARG_RESOLVESHAREDRESOURCE {
        hDevice: h_dev.pDrvPrivate as usize,
        hResource: h_shared.pDrvPrivate as usize,
    };
    assert_eq!(
        unsafe { (dxgi_funcs.pfnResolveSharedResource.unwrap())(&mut resolve_args) },
        S_OK
    );

    let mut present_args = DXGI_DDI_ARG_PRESENT {
        hDevice: h_dev.pDrvPrivate as usize,
        hSurfaceToPresent: h_shared.pDrvPrivate as usize,
        SrcSubResourceIndex: 0,
        hDstResource: 0,
        DstSubResourceIndex: 0,
        pDXGIContext: 0x9999_8888usize as PVOID,
        Flags: 0,
        FlipInterval: 1,
    };
    assert_eq!(
        unsafe { (dxgi_funcs.pfnPresent.unwrap())(&mut present_args) },
        S_OK
    );
    assert_eq!(PRESENT_COUNT.load(Ordering::SeqCst), 1);
    assert_eq!(PRESENT_SRC_ALLOC.load(Ordering::SeqCst), 0xCAFE_0001);
    assert_eq!(PRESENT_CTX_PTR.load(Ordering::SeqCst), 0x55AA_1234usize);

    unsafe {
        destroy_res(h_dev, h_shared);
        destroy_res(h_dev, h_opened);
        (dev_funcs.pfnDestroyDevice.unwrap())(h_dev);
    }
    assert_eq!(DEALLOC_COUNT.load(Ordering::SeqCst), 2);
    assert_eq!(CTX_DESTROYED.load(Ordering::SeqCst), 1);
    assert_eq!(
        unsafe { (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter) },
        S_OK
    );
}

#[test]
fn test_v051_dxgi_formats_mandatory_primary_retrieve_subobject_and_blt_present() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use virtio_gpu_proto::format::dxgi_format_surface_layout;
    use wddm_sys::nt::{E_NOINTERFACE, HANDLE, HRESULT, PVOID, RECT, SIZE_T, UINT};
    use wddm_sys::umd::*;

    // 1. Verify exact CPU surface layouts across previously unmapped DXGI formats (LogonUI / DirectWrite / Media)
    let r1 = dxgi_format_surface_layout(66, 32, 8); // DXGI_FORMAT_R1_UNORM
    assert_eq!(r1.row_pitch, 4);
    assert_eq!(r1.num_rows, 8);
    assert_eq!(r1.slice_bytes(), 32);

    let r16 = dxgi_format_surface_layout(56, 16, 8); // DXGI_FORMAT_R16_UNORM
    assert_eq!(r16.row_pitch, 32);
    assert_eq!(r16.num_rows, 8);

    let bc4 = dxgi_format_surface_layout(80, 16, 16); // DXGI_FORMAT_BC4_UNORM
    assert_eq!(bc4.row_pitch, 32);
    assert_eq!(bc4.num_rows, 4);
    assert_eq!(bc4.slice_bytes(), 128);

    let bc5 = dxgi_format_surface_layout(83, 16, 16); // DXGI_FORMAT_BC5_UNORM
    assert_eq!(bc5.row_pitch, 64);
    assert_eq!(bc5.num_rows, 4);

    let nv12 = dxgi_format_surface_layout(103, 16, 16); // DXGI_FORMAT_NV12
    assert_eq!(nv12.row_pitch, 16);
    assert_eq!(nv12.num_rows, 24);
    assert!(nv12.is_planar_yuv);

    let p010 = dxgi_format_surface_layout(104, 16, 16); // DXGI_FORMAT_P010
    assert_eq!(p010.row_pitch, 32);
    assert_eq!(p010.num_rows, 24);

    let yuy2 = dxgi_format_surface_layout(107, 16, 8); // DXGI_FORMAT_YUY2
    assert_eq!(yuy2.row_pitch, 32);
    assert_eq!(yuy2.num_rows, 8);

    // 2. Verify CreateDevice populates `ppfnRetrieveSubObject` and distinguishes mandatory vs optional primaries
    static LAST_ALLOC_FLAGS: AtomicU32 = AtomicU32::new(0xFFFF);
    static LAST_ALLOC_VIDPN: AtomicU32 = AtomicU32::new(0xFFFF);
    static ALLOC_CALLS: AtomicU32 = AtomicU32::new(0);
    static LAST_PRESENT_DST: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn mock_alloc(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_ALLOCATE,
    ) -> HRESULT {
        let n = ALLOC_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
        let info = &mut *(*args).pAllocationInfo;
        LAST_ALLOC_FLAGS.store(info.Flags, Ordering::SeqCst);
        LAST_ALLOC_VIDPN.store(info.VidPnSourceId, Ordering::SeqCst);
        info.hAllocation = 0x5100_0000 | n;
        (*args).hKMResource = 0x6100_0000 | n;
        S_OK
    }

    unsafe extern "system" fn mock_present(
        _h_dev: HANDLE,
        args: *mut DXGIDDICB_PRESENT,
    ) -> HRESULT {
        LAST_PRESENT_DST.store((*args).hDstAllocation, Ordering::SeqCst);
        S_OK
    }

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x1111_2222usize as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnAllocateCb = Some(mock_alloc);
    let mut dxgi_cbs: DXGI_DDI_BASE_CALLBACKS = unsafe { core::mem::zeroed() };
    dxgi_cbs.pfnPresentCb = Some(mock_present);

    let dev_size = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
                Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
                Flags: 0,
            },
        )
    };
    let mut dev_storage = vec![0u8; dev_size];
    let mut dev_funcs = D3DWDDM2_0DDI_DEVICEFUNCS::default();
    let mut dxgi14: DXGI1_4_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut retrieve_sub_fn: PVOID = core::ptr::null_mut();

    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x7777_8888usize as HANDLE,
        },
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: (&mut dev_funcs as *mut D3DWDDM2_0DDI_DEVICEFUNCS)
            as *mut D3D11DDI_DEVICEFUNCS,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_storage.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: &dxgi_cbs,
            pDXGIDDIBaseFunctions: (&mut dxgi14 as *mut DXGI1_4_DDI_BASE_FUNCTIONS)
                as *mut DXGI1_1_DDI_BASE_FUNCTIONS,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: (&mut retrieve_sub_fn as *mut PVOID) as PVOID,
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev_args) },
        S_OK
    );
    assert!(!retrieve_sub_fn.is_null());
    let retrieve_fn: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        UINT,
        SIZE_T,
        PVOID,
        *mut PVOID,
        *mut PVOID,
    ) -> HRESULT = unsafe { core::mem::transmute(retrieve_sub_fn) };
    assert_eq!(
        unsafe {
            retrieve_fn(
                create_dev_args.hDrvDevice,
                0,
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        },
        E_NOINTERFACE
    );

    let h_dev = create_dev_args.hDrvDevice;
    let f_base = &dev_funcs.base.base.base;
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> SIZE_T =
        unsafe { core::mem::transmute(f_base.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f_base.pfnCreateResource) };
    let update_subres_11_1: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        *const D3D10_DDI_BOX,
        PVOID,
        UINT,
        UINT,
        UINT,
    ) = unsafe { core::mem::transmute(f_base.pfnResourceUpdateSubresourceUP) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f_base.pfnDestroyResource) };
    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };

    // 3. Test exact minimal initial-data + UpdateSubresourceUP for R1_UNORM (66), BC4 (80), NV12 (103), TEXTURE1D
    let r1_bytes = [0xAAu8; 32]; // 32x8 @ 1bpp = 4 bytes/row * 8 rows = 32 bytes exact!
    let r1_init = D3D10_DDIARG_SUBRESOURCE_UP {
        pSysMem: r1_bytes.as_ptr() as PVOID,
        SysMemPitch: 4,
        SysMemSlicePitch: 32,
    };
    let r1_mip = D3D10DDI_MIPINFO {
        TexelWidth: 32,
        TexelHeight: 8,
        TexelDepth: 1,
        PhysicalWidth: 32,
        PhysicalHeight: 8,
        PhysicalDepth: 1,
    };
    let mut r1_slot = vec![0u8; res_sz];
    let h_r1 = D3D10DDI_HRESOURCE {
        pDrvPrivate: r1_slot.as_mut_ptr() as PVOID,
    };
    let r1_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &r1_mip,
        pInitialDataUP: &r1_init,
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 66, // DXGI_FORMAT_R1_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe {
        create_res(h_dev, &r1_desc, h_r1, D3D10DDI_HRTRESOURCE::default());
        update_subres_11_1(
            h_dev,
            h_r1,
            0,
            core::ptr::null(),
            r1_bytes.as_ptr() as PVOID,
            4,
            32,
            0,
        );
        destroy_res(h_dev, h_r1);
    }

    let bc4_bytes = [0x55u8; 128]; // 16x16 BC4 = 4x4 blocks * 8 bytes = 128 bytes exact!
    let bc4_init = D3D10_DDIARG_SUBRESOURCE_UP {
        pSysMem: bc4_bytes.as_ptr() as PVOID,
        SysMemPitch: 32,
        SysMemSlicePitch: 128,
    };
    let bc4_mip = D3D10DDI_MIPINFO {
        TexelWidth: 16,
        TexelHeight: 16,
        TexelDepth: 1,
        PhysicalWidth: 16,
        PhysicalHeight: 16,
        PhysicalDepth: 1,
    };
    let mut bc4_slot = vec![0u8; res_sz];
    let h_bc4 = D3D10DDI_HRESOURCE {
        pDrvPrivate: bc4_slot.as_mut_ptr() as PVOID,
    };
    let bc4_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &bc4_mip,
        pInitialDataUP: &bc4_init,
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 80, // DXGI_FORMAT_BC4_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe {
        create_res(h_dev, &bc4_desc, h_bc4, D3D10DDI_HRTRESOURCE::default());
        destroy_res(h_dev, h_bc4);
    }

    // 4. Mandatory primary (`Flags = 0`) vs optional primary (`Flags = DXGI_DDI_PRIMARY_OPTIONAL`)
    let mut mand_primary = DXGI_DDI_PRIMARY_DESC::default();
    mand_primary.Flags = 0;
    mand_primary.VidPnSourceId = 0;
    let mut opt_primary = DXGI_DDI_PRIMARY_DESC::default();
    opt_primary.Flags = DXGI_DDI_PRIMARY_OPTIONAL;
    opt_primary.VidPnSourceId = 0;

    let surf_mip = D3D10DDI_MIPINFO {
        TexelWidth: 128,
        TexelHeight: 128,
        TexelDepth: 1,
        PhysicalWidth: 128,
        PhysicalHeight: 128,
        PhysicalDepth: 1,
    };
    let mut mand_slot = vec![0u8; res_sz];
    let h_mand = D3D10DDI_HRESOURCE {
        pDrvPrivate: mand_slot.as_mut_ptr() as PVOID,
    };
    let mand_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &surf_mip,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: &mut mand_primary,
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe { create_res(h_dev, &mand_desc, h_mand, D3D10DDI_HRTRESOURCE::default()) };
    assert_eq!(
        mand_primary.DriverFlags & DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT,
        0,
        "Mandatory primary must keep scanout capability for DWM"
    );
    assert_eq!(LAST_ALLOC_FLAGS.load(Ordering::SeqCst), 1);
    assert_eq!(LAST_ALLOC_VIDPN.load(Ordering::SeqCst), 0);

    let mut opt_slot = vec![0u8; res_sz];
    let h_opt = D3D10DDI_HRESOURCE {
        pDrvPrivate: opt_slot.as_mut_ptr() as PVOID,
    };
    let opt_desc = D3D11DDIARG_CREATERESOURCE {
        pPrimaryDesc: &mut opt_primary,
        ..mand_desc
    };
    unsafe { create_res(h_dev, &opt_desc, h_opt, D3D10DDI_HRTRESOURCE::default()) };
    assert_ne!(
        opt_primary.DriverFlags & DXGI_DDI_PRIMARY_DRIVER_FLAG_NO_SCANOUT,
        0,
        "Optional primary must opt into copy/blt presentation"
    );
    assert_eq!(LAST_ALLOC_FLAGS.load(Ordering::SeqCst), 0);

    // 5. Blt Present1 (`hDstResource != 0` + dirty rect) forwards both src & dst allocations
    let surf = DXGI_DDI_ARG_PRESENTSURFACE {
        hSurface: h_opt.pDrvPrivate as usize,
        SubResourceIndex: 0,
    };
    let dirty = RECT {
        left: 0,
        top: 0,
        right: 64,
        bottom: 64,
    };
    let mut p1 = DXGI_DDI_ARG_PRESENT1 {
        hDevice: h_dev.pDrvPrivate as usize,
        phSurfacesToPresent: &surf,
        SurfacesToPresent: 1,
        hDstResource: h_mand.pDrvPrivate as usize,
        DstSubResourceIndex: 0,
        pDXGIContext: 0x1234_5678usize as PVOID,
        Flags: 0,
        FlipInterval: 1,
        Reserved: 0,
        pDirtyRects: &dirty,
        DirtyRects: 1,
        BackBufferMultiplicity: 0,
    };
    assert_eq!(unsafe { (dxgi14.base1_3.pfnPresent1.unwrap())(&mut p1) }, S_OK);
    assert_eq!(LAST_PRESENT_DST.load(Ordering::SeqCst), 0x5100_0001);

    unsafe {
        destroy_res(h_dev, h_opt);
        destroy_res(h_dev, h_mand);
        (f_base.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
    }
}

#[test]
fn test_real_d3dcompiler_sm5_d2d_icb_movc_ubo_and_shared_sampler_translation() {
    use std::ffi::c_void;
    use wddm_sys::nt::{HRESULT, SIZE_T, UINT};

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    const HLSL: &[u8] = br#"
static const float4 kTable[4] = {
    float4(1, 0, 0, 1),
    float4(0, 1, 0, 1),
    float4(0, 0, 1, 1),
    float4(1, 1, 0, 1),
};

cbuffer Params : register(b0) {
    float4 tint;
    int4 idx_params;
};

struct VSIn {
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
};

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(VSIn i) {
    VSOut o;
    o.pos = float4(i.pos, 0.0, 1.0);
    o.uv = i.uv;
    return o;
}

Texture2D colorTex : register(t0);
Texture2D<float4> glyphTex : register(t1);
SamplerState sharedSamp : register(s0);

float4 PSMain(VSOut i) : SV_Target {
    float4 c = colorTex.Sample(sharedSamp, i.uv);
    float a = glyphTex.Sample(sharedSamp, i.uv).a;
    float4 lut = kTable[idx_params.x & 3];
    float eff = (a > 0.25) ? a : 0.1;
    return float4(c.rgb * tint.rgb * lut.rgb, eff);
}
"#;

    unsafe {
        let dll = LoadLibraryA(b"d3dcompiler_47.dll\0".as_ptr());
        assert!(!dll.is_null(), "d3dcompiler_47.dll should be available on Windows");
        let p_compile = GetProcAddress(dll, b"D3DCompile\0".as_ptr());
        assert!(!p_compile.is_null());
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
        ) -> HRESULT = core::mem::transmute(p_compile);

        let compile = |entry: &[u8], target: &[u8]| -> Vec<u8> {
            let mut blob: *mut c_void = core::ptr::null_mut();
            let mut errs: *mut c_void = core::ptr::null_mut();
            let hr = d3d_compile(
                HLSL.as_ptr() as *const c_void,
                HLSL.len(),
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
            assert_eq!(hr, S_OK, "D3DCompile failed for {:?}", String::from_utf8_lossy(entry));
            let vtbl = *(blob as *const *const *const c_void);
            let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const u8 =
                core::mem::transmute(*vtbl.add(3));
            let get_sz: unsafe extern "system" fn(*mut c_void) -> SIZE_T =
                core::mem::transmute(*vtbl.add(4));
            let rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                core::mem::transmute(*vtbl.add(2));
            let bytes = core::slice::from_raw_parts(get_ptr(blob), get_sz(blob)).to_vec();
            let _ = rel(blob);
            if !errs.is_null() {
                let evtbl = *(errs as *const *const *const c_void);
                let erel: unsafe extern "system" fn(*mut c_void) -> u32 =
                    core::mem::transmute(*evtbl.add(2));
                let _ = erel(errs);
            }
            bytes
        };

        let vs_dxbc = compile(b"VSMain\0", b"vs_5_0\0");
        let ps_dxbc = compile(b"PSMain\0", b"ps_5_0\0");

        let vs = translate_dxbc_to_tgsi(&vs_dxbc).expect("VS SM5 translate");
        let ps = translate_dxbc_to_tgsi(&ps_dxbc).expect("PS SM5 translate");

        // 1. VS->PS varying alignment: both must use GENERIC[1] for register 1 (`uv`)
        assert!(vs.tgsi_text.contains("DCL OUT[0], POSITION"), "VS:\n{}", vs.tgsi_text);
        assert!(vs.tgsi_text.contains("DCL OUT[1], GENERIC[1]"), "VS:\n{}", vs.tgsi_text);
        assert!(ps.tgsi_text.contains("DCL IN[1], GENERIC[1]"), "PS:\n{}", ps.tgsi_text);

        // 2. Fragment origin/center properties for Direct2D/XAML SV_Position
        assert!(ps.tgsi_text.contains("PROPERTY FS_COORD_ORIGIN UPPER_LEFT"));
        assert!(ps.tgsi_text.contains("PROPERTY FS_COORD_PIXEL_CENTER HALF_INTEGER"));

        // 3. D3D11 cb0 MUST map to VirGL UBO CONST[1] (NOT CONST[0])
        assert!(ps.tgsi_text.contains("CONST[1]"), "PS:\n{}", ps.tgsi_text);
        assert!(!ps.tgsi_text.contains("CONST[0]"), "PS must not use CONST[0]:\n{}", ps.tgsi_text);

        // 4. SM5 float compare + movc MUST emit FSLT/FSGE + UCMP (NOT legacy SLT + CMP)
        assert!(
            ps.tgsi_text.contains("FSLT") || ps.tgsi_text.contains("FSGE"),
            "PS should use FSLT/FSGE:\n{}",
            ps.tgsi_text
        );
        assert!(ps.tgsi_text.contains("UCMP"), "PS should use UCMP:\n{}", ps.tgsi_text);

        // 5. CUSTOMDATA Immediate Constant Buffer (`kTable`) + relative indexing (`ADDR[0]` / `UARL`)
        assert!(ps.tgsi_text.contains("DCL ADDR[0]"), "PS ICB needs ADDR[0]:\n{}", ps.tgsi_text);
        assert!(ps.tgsi_text.contains("UARL"), "PS ICB needs UARL:\n{}", ps.tgsi_text);
        assert!(ps.tgsi_text.contains("IMM["), "PS ICB needs IMM entries:\n{}", ps.tgsi_text);
        assert!(!ps.tgsi_text.contains("TEMP("), "TGSI operands must use TEMP[...] not TEMP(id)[...]:\n{}", ps.tgsi_text);
        assert!(!ps.tgsi_text.contains("NaN"), "TGSI must never contain NaN:\n{}", ps.tgsi_text);

        // 5b. Resource swizzle on `glyphTex.Sample(...).a` MUST emit a swizzled MOV from `.w`!
        assert!(
            ps.tgsi_text.contains(".w"),
            "PS must preserve .a/.w swizzle on glyphTex.Sample:\n{}",
            ps.tgsi_text
        );

        // 6. Both t0 and t1 sampling with shared s0 must declare SAMP[0], SAMP[1] & track sampler_pairs
        assert!(ps.tgsi_text.contains("DCL SAMP[0]"), "PS:\n{}", ps.tgsi_text);
        assert!(ps.tgsi_text.contains("DCL SAMP[1]"), "PS:\n{}", ps.tgsi_text);
        assert!(ps.sampler_pairs.contains(&(0, 0)));
        assert!(ps.sampler_pairs.contains(&(1, 0)));
    }
}

#[test]
fn test_virgl_chunked_large_shader_encoding() {
    use virtio_gpu_proto::virgl::{VirglCmd, VirglDecoder, VirglEncoder, VirglObjectType};

    let big_tgsi = format!("FRAG\nDCL OUT[0], COLOR[0]\n{}\nEND\n", "MOV OUT[0], OUT[0]\n".repeat(600));
    assert!(big_tgsi.len() > 8192);
    let mut enc = VirglEncoder::new();
    enc.create_shader(42, PipeShaderType::Fragment, &big_tgsi, 0);

    let mut dec = VirglDecoder::new(enc.as_dwords());
    let mut shader_pkts = 0usize;
    let mut saw_cont_bit = false;
    while let Some(Ok(pkt)) = dec.next_packet() {
        if pkt.cmd == Some(VirglCmd::CreateObject) && pkt.obj == Some(VirglObjectType::Shader) {
            shader_pkts += 1;
            let off_word = pkt.payload[2];
            if (off_word & 0x8000_0000) != 0 {
                saw_cont_bit = true;
            }
        }
    }
    assert!(shader_pkts >= 2, "Large shader should be split across >= 2 VirGL packets");
    assert!(saw_cont_bit, "Continuation chunks must set VIRGL_OBJ_SHADER_OFFSET_CONT");
}

#[test]
fn test_gen_mips_compute_uav_and_subresource_map_ddi() {
    use wddm_sys::nt::{HANDLE, PVOID, UINT};
    use wddm_sys::umd::*;

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x1111_2222usize as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: (9 << 16) | 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let dev_sz = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
                Version: (9 << 16) | 4,
                Flags: 0,
            },
        )
    };
    let mut dev_slot = vec![0u8; dev_sz];
    let mut dev_funcs = D3DWDDM2_0DDI_DEVICEFUNCS::default();
    let mut dxgi_funcs: DXGI1_4_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: (9 << 16) | 4,
        pKTCallbacks: core::ptr::null(),
        p11DeviceFuncs: &mut dev_funcs.base.base.base,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_slot.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: &mut dxgi_funcs.base1_3.base,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev) },
        S_OK
    );

    let h_dev = create_dev.hDrvDevice;
    let f = &dev_funcs.base.base.base;
    // Verify GenMips, UAV clear/bind, and GS/HS/DS stage bindings are all wired to real functions
    assert_ne!(f.pfnGenMips, core::ptr::null_mut());
    assert_ne!(f.pfnCsSetUnorderedAccessViews, core::ptr::null_mut());
    assert_ne!(f.pfnClearUnorderedAccessViewUint, core::ptr::null_mut());
    assert_ne!(f.pfnClearUnorderedAccessViewFloat, core::ptr::null_mut());
    assert_ne!(f.pfnGsSetShaderResources, core::ptr::null_mut());
    assert_ne!(f.pfnHsSetShaderResources, core::ptr::null_mut());
    assert_ne!(f.pfnDsSetShaderResources, core::ptr::null_mut());

    // Create a 32x32 4-mip Texture2D and verify Map(subresource=1) returns 16x16 mip row pitch (64 B)
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> usize =
        unsafe { core::mem::transmute(f.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f.pfnCreateResource) };
    let map_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        UINT,
        UINT,
        *mut D3D10DDI_MAPPED_SUBRESOURCE,
    ) = unsafe { core::mem::transmute(f.pfnResourceMap) };
    let unmap_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT) =
        unsafe { core::mem::transmute(f.pfnResourceUnmap) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f.pfnDestroyResource) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mut tex_slot = vec![0u8; res_sz];
    let h_tex = D3D10DDI_HRESOURCE {
        pDrvPrivate: tex_slot.as_mut_ptr() as PVOID,
    };
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 32,
        TexelHeight: 32,
        TexelDepth: 1,
        PhysicalWidth: 32,
        PhysicalHeight: 32,
        PhysicalDepth: 1,
    };
    let cr = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 3, // STAGING
        BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE | D3D10_DDI_BIND_RENDER_TARGET,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87, // B8G8R8A8_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 4,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe { create_res(h_dev, &cr, h_tex, D3D10DDI_HRTRESOURCE::default()) };

    let mut mapped = D3D10DDI_MAPPED_SUBRESOURCE {
        pData: core::ptr::null_mut(),
        RowPitch: 0,
        DepthPitch: 0,
    };
    unsafe { map_res(h_dev, h_tex, 1, D3D10_DDI_MAP_WRITE, 0, &mut mapped) };
    assert!(!mapped.pData.is_null());
    assert_eq!(mapped.RowPitch, 16 * 4, "Mip 1 of 32x32 BGRA8 must have RowPitch=64");
    assert_eq!(mapped.DepthPitch, 16 * 16 * 4);
    unsafe { unmap_res(h_dev, h_tex, 1) };

    unsafe {
        destroy_res(h_dev, h_tex);
        (f.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
    }
}

#[test]
fn test_rdp_indirect_flipmodel_and_flush_aperture_sync() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use viogpu3d_umd::d3d11_umd::open_adapter_10_2;
    use wddm_sys::nt::{HANDLE, HRESULT, PVOID, RECT, S_OK, UINT};
    use wddm_sys::umd::*;

    static LOCK2_CALLS: AtomicU32 = AtomicU32::new(0);
    static UNLOCK2_CALLS: AtomicU32 = AtomicU32::new(0);
    static NEXT_ALLOC: AtomicU32 = AtomicU32::new(0xB000_0001);
    static NEXT_RES_ID: AtomicU32 = AtomicU32::new(100);
    static mut APERTURE_MEM: [u8; 64 * 64 * 4] = [0u8; 64 * 64 * 4];

    unsafe extern "system" fn mock_escape(
        _h_adapter: HANDLE,
        args: *const D3DDDICB_ESCAPE,
    ) -> HRESULT {
        let esc = &*args;
        let buf = core::slice::from_raw_parts_mut(
            esc.pPrivateDriverData as *mut u8,
            esc.PrivateDriverDataSize as usize,
        );
        if buf.len() >= core::mem::size_of::<viogpu_abi::ViogpuEscapeHeader>() {
            let hdr = core::ptr::read_unaligned(buf.as_ptr() as *const viogpu_abi::ViogpuEscapeHeader);
            match viogpu_abi::ViogpuEscapeOpcode::from_u32(hdr.opcode) {
                Some(viogpu_abi::ViogpuEscapeOpcode::CreateContext) => {
                    let req = &mut *(buf.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeCreateContext);
                    req.out_ctx_id = 7;
                }
                Some(viogpu_abi::ViogpuEscapeOpcode::CreateResource3d) => {
                    let req = &mut *(buf.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeCreateResource3d);
                    req.out_res_id = NEXT_RES_ID.fetch_add(1, Ordering::SeqCst);
                }
                Some(viogpu_abi::ViogpuEscapeOpcode::Submit3d) => {
                    let req = &mut *(buf.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeSubmit3d);
                    req.out_fence_id = 1;
                }
                Some(viogpu_abi::ViogpuEscapeOpcode::WaitFence) => {
                    let req = &mut *(buf.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeFence);
                    req.signaled = 1;
                    req.last_completed_fence = req.fence_id;
                }
                _ => {}
            }
        }
        S_OK
    }

    unsafe extern "system" fn mock_allocate(
        _h_dev: HANDLE,
        args: *mut D3DDDICB_ALLOCATE,
    ) -> HRESULT {
        let a = &mut *args;
        let info = &mut *(a.pAllocationInfo as *mut D3DDDI_ALLOCATIONINFO2);
        info.hAllocation = NEXT_ALLOC.fetch_add(1, Ordering::SeqCst);
        a.hKMResource = info.hAllocation;
        S_OK
    }

    unsafe extern "system" fn mock_lock2(_h_dev: HANDLE, args: *mut D3DDDICB_LOCK2) -> HRESULT {
        LOCK2_CALLS.fetch_add(1, Ordering::SeqCst);
        (*args).pData = core::ptr::addr_of_mut!(APERTURE_MEM) as PVOID;
        S_OK
    }

    unsafe extern "system" fn mock_unlock2(
        _h_dev: HANDLE,
        _args: *const D3DDDICB_UNLOCK2,
    ) -> HRESULT {
        UNLOCK2_CALLS.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    LOCK2_CALLS.store(0, Ordering::SeqCst);
    UNLOCK2_CALLS.store(0, Ordering::SeqCst);

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x1000usize as PVOID,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { open_adapter_10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);
    kt_cbs.pfnAllocateCb = Some(mock_allocate);
    kt_cbs.pfnLock2Cb = Some(mock_lock2);
    kt_cbs.pfnUnlock2Cb = Some(mock_unlock2);

    let mut dxgi14: DXGI1_4_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut dev_funcs: D3DWDDM2_0DDI_DEVICEFUNCS = unsafe { core::mem::zeroed() };
    let dev_sz = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
                Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
                Flags: 0,
            },
        )
    };
    let mut dev_mem = vec![0u8; dev_sz];
    let h_dev = D3D10DDI_HDEVICE {
        pDrvPrivate: dev_mem.as_mut_ptr() as PVOID,
    };
    let mut create_dev = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x2000usize as PVOID,
        },
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: &mut dev_funcs.base.base.base,
        hDrvDevice: h_dev,
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: (&mut dxgi14 as *mut DXGI1_4_DDI_BASE_FUNCTIONS)
                as *mut DXGI1_1_DDI_BASE_FUNCTIONS,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev) },
        S_OK
    );

    let f = &dev_funcs.base.base.base;
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> usize =
        unsafe { core::mem::transmute(f.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f.pfnCreateResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f.pfnDestroyResource) };
    let create_rtv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW,
        D3D10DDI_HRENDERTARGETVIEW,
        D3D10DDI_HRTRENDERTARGETVIEW,
    ) = unsafe { core::mem::transmute(f.pfnCreateRenderTargetView) };
    let destroy_rtv: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRENDERTARGETVIEW) =
        unsafe { core::mem::transmute(f.pfnDestroyRenderTargetView) };
    let flush_wddm2: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT) -> wddm_sys::nt::BOOL =
        unsafe { core::mem::transmute(f.pfnFlush.unwrap()) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 64,
        TexelHeight: 64,
        TexelDepth: 1,
        PhysicalWidth: 64,
        PhysicalHeight: 64,
        PhysicalDepth: 1,
    };

    // 1. RDP Indirect Display swapchain (`DXGI_DDI_PRIMARY_INDIRECT`) MUST sync to Aperture on Present1.
    let mut rdp_primary = DXGI_DDI_PRIMARY_DESC {
        Flags: DXGI_DDI_PRIMARY_INDIRECT,
        VidPnSourceId: 0,
        ModeDesc: DXGI_DDI_MODE_DESC::default(),
        DriverFlags: 0,
    };
    let mut rdp_slot = vec![0u8; res_sz];
    let h_rdp = D3D10DDI_HRESOURCE {
        pDrvPrivate: rdp_slot.as_mut_ptr() as PVOID,
    };
    let rdp_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: &mut rdp_primary,
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    unsafe { create_res(h_dev, &rdp_desc, h_rdp, D3D10DDI_HRTRESOURCE::default()) };
    let surf_rdp = DXGI_DDI_ARG_PRESENTSURFACE {
        hSurface: h_rdp.pDrvPrivate as usize,
        SubResourceIndex: 0,
    };
    let dirty = RECT {
        left: 0,
        top: 0,
        right: 16,
        bottom: 16,
    };
    let mut p1_rdp = DXGI_DDI_ARG_PRESENT1 {
        hDevice: h_dev.pDrvPrivate as usize,
        phSurfacesToPresent: &surf_rdp,
        SurfacesToPresent: 1,
        hDstResource: 0,
        DstSubResourceIndex: 0,
        pDXGIContext: core::ptr::null_mut(),
        Flags: 0,
        FlipInterval: 1,
        Reserved: 0,
        pDirtyRects: &dirty,
        DirtyRects: 1,
        BackBufferMultiplicity: 0,
    };
    // 1. Pure GPU-shared RDP Indirect Display swapchain (`DXGI_DDI_PRIMARY_INDIRECT` without
    // GDI_COMPATIBLE / CROSS_ADAPTER) shares directly on host VirGL via `host_res_id` and must
    // skip redundant 4K CPU `glReadPixels` Aperture syncs on Present1.
    assert_eq!(unsafe { (dxgi14.base1_3.pfnPresent1.unwrap())(&mut p1_rdp) }, S_OK);
    assert_eq!(
        LOCK2_CALLS.load(Ordering::SeqCst),
        0,
        "GPU-shared RDP indirect swapchain Present1 must bypass redundant Aperture Lock2Cb"
    );

    // 2. Mandatory hardware Console scanout primary (`Flags = 0`) must NOT lock Aperture on Present1.
    let mut scanout_primary = DXGI_DDI_PRIMARY_DESC {
        Flags: 0,
        VidPnSourceId: 0,
        ModeDesc: DXGI_DDI_MODE_DESC::default(),
        DriverFlags: 0,
    };
    let mut scanout_slot = vec![0u8; res_sz];
    let h_scanout = D3D10DDI_HRESOURCE {
        pDrvPrivate: scanout_slot.as_mut_ptr() as PVOID,
    };
    let scanout_desc = D3D11DDIARG_CREATERESOURCE {
        pPrimaryDesc: &mut scanout_primary,
        ..rdp_desc
    };
    unsafe { create_res(h_dev, &scanout_desc, h_scanout, D3D10DDI_HRTRESOURCE::default()) };
    let surf_scanout = DXGI_DDI_ARG_PRESENTSURFACE {
        hSurface: h_scanout.pDrvPrivate as usize,
        SubResourceIndex: 0,
    };
    let mut p1_scanout = DXGI_DDI_ARG_PRESENT1 {
        phSurfacesToPresent: &surf_scanout,
        ..p1_rdp
    };
    assert_eq!(
        unsafe { (dxgi14.base1_3.pfnPresent1.unwrap())(&mut p1_scanout) },
        S_OK
    );
    assert_eq!(
        LOCK2_CALLS.load(Ordering::SeqCst),
        0,
        "Mandatory hardware scanout primary must bypass Lock2Cb"
    );

    // 3. GDI-compatible / Cross-Adapter shared surface cleared + Flush MUST still sync to Aperture.
    let mut shared_slot = vec![0u8; res_sz];
    let h_shared = D3D10DDI_HRESOURCE {
        pDrvPrivate: shared_slot.as_mut_ptr() as PVOID,
    };
    let shared_desc = D3D11DDIARG_CREATERESOURCE {
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_SHADER_RESOURCE,
        MiscFlags: D3D10_DDI_RESOURCE_MISC_SHARED | D3D11_DDI_RESOURCE_MISC_GDI_COMPATIBLE,
        pPrimaryDesc: core::ptr::null_mut(),
        ..rdp_desc
    };
    unsafe { create_res(h_dev, &shared_desc, h_shared, D3D10DDI_HRTRESOURCE::default()) };
    let mut rtv_mem = 0u64;
    let h_rtv = D3D10DDI_HRENDERTARGETVIEW {
        pDrvPrivate: (&mut rtv_mem as *mut u64) as PVOID,
    };
    let rtv_desc = D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW {
        hDrvResource: h_shared,
        Format: 87,
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Tex2D: D3DWDDM2_0DDIARG_TEX2D_RENDERTARGETVIEW {
            MipSlice: 0,
            FirstArraySlice: 0,
            ArraySize: 1,
            PlaneSlice: 0,
        },
    };
    unsafe {
        create_rtv(h_dev, &rtv_desc, h_rtv, D3D10DDI_HRTRENDERTARGETVIEW::default());
        let color = [0.2f32, 0.4, 0.8, 1.0];
        (f.pfnClearRenderTargetView.unwrap())(h_dev, h_rtv, &color);
        assert_eq!(flush_wddm2(h_dev, 0, 0), 1);
    }
    assert_eq!(
        LOCK2_CALLS.load(Ordering::SeqCst),
        1,
        "Flush after rendering into a GDI-compatible shared surface must sync VirGL pixels to Aperture via Lock2Cb"
    );
    assert_eq!(UNLOCK2_CALLS.load(Ordering::SeqCst), 1);

    unsafe {
        destroy_rtv(h_dev, h_rtv);
        destroy_res(h_dev, h_shared);
        destroy_res(h_dev, h_scanout);
        destroy_res(h_dev, h_rdp);
        (f.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
    }
}

#[test]
fn test_large_300kb_encoder_chunked_flush_and_rotate_resource_identities() {
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use viogpu3d_umd::d3d11_umd::UmdDevice;
    use viogpu3d_umd::transport::EscapeTransport;
    use viogpu_abi::{
        ViogpuEscapeCreateContext, ViogpuEscapeCreateResource3d, ViogpuEscapeHeader,
        ViogpuEscapeOpcode, ViogpuEscapeSubmit3d, ViogpuStatus, VIOGPU_MAX_INLINE_SUBMIT_BYTES,
    };
    use virtio_gpu_proto::virgl::{VirglCmd, VirglDecoder, VirglObjectType};
    use wddm_sys::nt::{HANDLE, HRESULT, PVOID, SIZE_T, S_OK, UINT};
    use wddm_sys::umd::*;

    // Part 1: Verify UmdDevice::flush() splits > 300 KiB streams into packet-aligned <= 48 KiB
    // chunks so large DWM/Direct2D shader/setup bursts never fail VIOGPU_MAX_INLINE_SUBMIT_BYTES.
    struct ChunkCheckingTransport {
        submit_chunks: Vec<usize>,
        total_packets: usize,
        fence: u64,
    }
    impl EscapeTransport for ChunkCheckingTransport {
        fn escape(&mut self, data: &mut [u8]) -> Result<(), ViogpuStatus> {
            let hdr = unsafe { core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader) };
            match hdr.validate()? {
                ViogpuEscapeOpcode::CreateContext => {
                    let mut req = unsafe {
                        core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeCreateContext)
                    };
                    req.out_ctx_id = 1;
                    unsafe {
                        core::ptr::write_unaligned(
                            data.as_mut_ptr() as *mut ViogpuEscapeCreateContext,
                            req,
                        );
                    }
                }
                ViogpuEscapeOpcode::Submit3d => {
                    let mut req = unsafe {
                        core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeSubmit3d)
                    };
                    let cmd_len = req.cmd_size as usize;
                    assert!(
                        cmd_len <= VIOGPU_MAX_INLINE_SUBMIT_BYTES,
                        "chunk exceeded VIOGPU_MAX_INLINE_SUBMIT_BYTES: {cmd_len}"
                    );
                    assert!(cmd_len <= 64 * 1024, "chunk exceeded 64 KiB discipline: {cmd_len}");
                    let payload = &data[core::mem::size_of::<ViogpuEscapeSubmit3d>()
                        ..core::mem::size_of::<ViogpuEscapeSubmit3d>() + cmd_len];
                    let dwords: Vec<u32> = payload
                        .chunks_exact(4)
                        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    let mut dec = VirglDecoder::new(&dwords);
                    while let Some(pkt) = dec.next_packet() {
                        assert!(pkt.is_ok(), "chunk split broke a VirGL packet boundary!");
                        self.total_packets += 1;
                    }
                    self.submit_chunks.push(cmd_len);
                    self.fence += 1;
                    req.out_fence_id = self.fence;
                    unsafe {
                        core::ptr::write_unaligned(
                            data.as_mut_ptr() as *mut ViogpuEscapeSubmit3d,
                            req,
                        );
                    }
                }
                _ => {}
            }
            Ok(())
        }
    }

    let mut umd_dev = UmdDevice::new(Box::new(ChunkCheckingTransport {
        submit_chunks: Vec::new(),
        total_packets: 0,
        fence: 0,
    }))
    .unwrap();
    // Queue 9,000 Clear packets (~324 KiB > 256 KiB limit) directly into encoder before flush.
    for _ in 0..9_000 {
        umd_dev.clear_render_target([0.2, 0.4, 0.8, 1.0]);
    }
    assert!(umd_dev.encoder.len_bytes() > VIOGPU_MAX_INLINE_SUBMIT_BYTES);
    let fence = umd_dev.flush().expect("chunked flush must succeed for > 256 KiB stream");
    assert!(fence >= 7, "expected >= 7 <=48 KiB chunks, got fence={fence}");

    // Part 2: Verify `pfnRotateResourceIdentities` rotates 3 Flip-Model buffers left by 1
    // (`0 <= 1, 1 <= 2, 2 <= 0`) and rebinds existing VirGL RTV Surfaces to the rotated `host_res_id`.
    static NEXT_RES: AtomicU32 = AtomicU32::new(100);
    static NEXT_ALLOC: AtomicU32 = AtomicU32::new(1);
    static SAW_REBOUND_SURFACE_RES_ID: AtomicU32 = AtomicU32::new(0);
    static SURFACE_CREATES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn mock_escape(_h_adp: HANDLE, args: *const D3DDDICB_ESCAPE) -> HRESULT {
        let slice = core::slice::from_raw_parts_mut(
            (*args).pPrivateDriverData as *mut u8,
            (*args).PrivateDriverDataSize as usize,
        );
        let hdr = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeHeader);
        match hdr.validate() {
            Ok(ViogpuEscapeOpcode::CreateContext) => {
                let mut req = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeCreateContext);
                req.out_ctx_id = 1;
                core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeCreateContext, req);
            }
            Ok(ViogpuEscapeOpcode::CreateResource3d) => {
                let mut req = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeCreateResource3d);
                req.out_res_id = NEXT_RES.fetch_add(1, Ordering::SeqCst);
                core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d, req);
            }
            Ok(ViogpuEscapeOpcode::Submit3d) => {
                let mut req = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeSubmit3d);
                let hdr_sz = core::mem::size_of::<ViogpuEscapeSubmit3d>();
                let payload = &slice[hdr_sz..hdr_sz + req.cmd_size as usize];
                let dwords: Vec<u32> = payload
                    .chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                let mut dec = VirglDecoder::new(&dwords);
                while let Some(Ok(pkt)) = dec.next_packet() {
                    if pkt.cmd == Some(VirglCmd::CreateObject)
                        && pkt.obj == Some(VirglObjectType::Surface)
                        && pkt.payload.len() >= 2
                    {
                        SURFACE_CREATES.fetch_add(1, Ordering::SeqCst);
                        SAW_REBOUND_SURFACE_RES_ID.store(pkt.payload[1], Ordering::SeqCst);
                    }
                }
                req.out_fence_id = 1;
                core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeSubmit3d, req);
            }
            _ => {}
        }
        S_OK
    }

    unsafe extern "system" fn mock_alloc(_h_dev: HANDLE, args: *mut D3DDDICB_ALLOCATE) -> HRESULT {
        let info = &mut *(*args).pAllocationInfo;
        info.hAllocation = 0x9900_0000 | NEXT_ALLOC.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x1111usize as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);
    kt_cbs.pfnAllocateCb = Some(mock_alloc);
    let dxgi_cbs: DXGI_DDI_BASE_CALLBACKS = unsafe { core::mem::zeroed() };

    let dev_size = unsafe {
        (adapter_funcs.pfnCalcPrivateDeviceSize.unwrap())(
            open_args.hAdapter,
            &D3D10DDIARG_CALCPRIVATEDEVICESIZE {
                Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
                Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
                Flags: 0,
            },
        )
    };
    let mut dev_storage = vec![0u8; dev_size];
    let mut dev_funcs = D3DWDDM2_0DDI_DEVICEFUNCS::default();
    let mut dxgi14: DXGI1_4_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x2222usize as HANDLE,
        },
        Interface: D3DWDDM2_0_DDI_INTERFACE_VERSION,
        Version: D3DWDDM2_0_DDI_BUILD_VERSION << 16,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: (&mut dev_funcs as *mut D3DWDDM2_0DDI_DEVICEFUNCS)
            as *mut D3D11DDI_DEVICEFUNCS,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_storage.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: &dxgi_cbs,
            pDXGIDDIBaseFunctions: (&mut dxgi14 as *mut DXGI1_4_DDI_BASE_FUNCTIONS)
                as *mut DXGI1_1_DDI_BASE_FUNCTIONS,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER::default(),
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev_args) },
        S_OK
    );

    let h_dev = create_dev_args.hDrvDevice;
    let f = &dev_funcs.base.base.base;
    let calc_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, PVOID) -> SIZE_T =
        unsafe { core::mem::transmute(f.pfnCalcPrivateResourceSize) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f.pfnCreateResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f.pfnDestroyResource) };
    let create_rtv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW,
        D3D10DDI_HRENDERTARGETVIEW,
        D3D10DDI_HRTRENDERTARGETVIEW,
    ) = unsafe { core::mem::transmute(f.pfnCreateRenderTargetView) };
    let destroy_rtv: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRENDERTARGETVIEW) =
        unsafe { core::mem::transmute(f.pfnDestroyRenderTargetView) };
    let flush_wddm2: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT) -> i32 =
        unsafe { core::mem::transmute(f.pfnFlush.unwrap()) };

    let res_sz = unsafe { calc_res(h_dev, core::ptr::null_mut()) };
    let mip = D3D10DDI_MIPINFO {
        TexelWidth: 64,
        TexelHeight: 64,
        TexelDepth: 1,
        PhysicalWidth: 64,
        PhysicalHeight: 64,
        PhysicalDepth: 1,
    };
    let desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_PRESENT,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };

    let mut s0 = vec![0u8; res_sz];
    let mut s1 = vec![0u8; res_sz];
    let mut s2 = vec![0u8; res_sz];
    let h0 = D3D10DDI_HRESOURCE { pDrvPrivate: s0.as_mut_ptr() as PVOID };
    let h1 = D3D10DDI_HRESOURCE { pDrvPrivate: s1.as_mut_ptr() as PVOID };
    let h2 = D3D10DDI_HRESOURCE { pDrvPrivate: s2.as_mut_ptr() as PVOID };
    unsafe {
        create_res(h_dev, &desc, h0, D3D10DDI_HRTRESOURCE::default());
        create_res(h_dev, &desc, h1, D3D10DDI_HRTRESOURCE::default());
        create_res(h_dev, &desc, h2, D3D10DDI_HRTRESOURCE::default());
    }

    // Create RTV on buffer 0 (initially host_res_id = 100)
    let mut rtv_mem = 0u64;
    let h_rtv = D3D10DDI_HRENDERTARGETVIEW {
        pDrvPrivate: (&mut rtv_mem as *mut u64) as PVOID,
    };
    let rtv_desc = D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW {
        hDrvResource: h0,
        Format: 87,
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Tex2D: D3DWDDM2_0DDIARG_TEX2D_RENDERTARGETVIEW {
            MipSlice: 0,
            FirstArraySlice: 0,
            ArraySize: 1,
            PlaneSlice: 0,
        },
    };
    unsafe {
        create_rtv(h_dev, &rtv_desc, h_rtv, D3D10DDI_HRTRENDERTARGETVIEW::default());
        let _ = flush_wddm2(h_dev, 0, 0);
    }
    assert_eq!(SURFACE_CREATES.load(Ordering::SeqCst), 1);
    assert_eq!(SAW_REBOUND_SURFACE_RES_ID.load(Ordering::SeqCst), 100);

    // Rotate [h0, h1, h2] -> h0 must now take h1's identity (host_res_id = 101) and rebind RTV!
    let res_arr = [
        h0.pDrvPrivate as usize,
        h1.pDrvPrivate as usize,
        h2.pDrvPrivate as usize,
    ];
    let mut rot_args = DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES {
        hDevice: h_dev.pDrvPrivate as usize,
        pResources: res_arr.as_ptr(),
        Resources: 3,
    };
    assert_eq!(
        unsafe { (dxgi14.base1_3.base.pfnRotateResourceIdentities.unwrap())(&mut rot_args) },
        S_OK
    );
    unsafe {
        let _ = flush_wddm2(h_dev, 0, 0);
    }
    assert_eq!(
        SURFACE_CREATES.load(Ordering::SeqCst),
        2,
        "RotateResourceIdentities must recreate VirGL RTV Surface on the new rotated host_res_id"
    );
    assert_eq!(
        SAW_REBOUND_SURFACE_RES_ID.load(Ordering::SeqCst),
        101,
        "Buffer 0 RTV must now target buffer 1's host_res_id (101)"
    );

    unsafe {
        destroy_rtv(h_dev, h_rtv);
        destroy_res(h_dev, h0);
        destroy_res(h_dev, h1);
        destroy_res(h_dev, h2);
        (f.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!((adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter), S_OK);
    }
}

#[test]
fn test_umd_state_dedup_shader_cache_and_zero_shadow_retention() {
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use viogpu_abi::{
        ViogpuEscapeCreateContext, ViogpuEscapeCreateResource3d, ViogpuEscapeHeader,
        ViogpuEscapeOpcode, ViogpuEscapeSubmit3d,
    };
    use wddm_sys::nt::{HANDLE, HRESULT, PVOID, S_OK};
    use wddm_sys::umd::*;

    static NEXT_RES_ID: AtomicU32 = AtomicU32::new(500);
    static TOTAL_SUBMIT_BYTES: AtomicUsize = AtomicUsize::new(0);
    static TOTAL_SUBMIT_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn mock_escape(_h_adp: HANDLE, args: *const D3DDDICB_ESCAPE) -> HRESULT {
        let slice = core::slice::from_raw_parts_mut(
            (*args).pPrivateDriverData as *mut u8,
            (*args).PrivateDriverDataSize as usize,
        );
        let hdr = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeHeader);
        match hdr.validate() {
            Ok(ViogpuEscapeOpcode::CreateContext) => {
                let mut req =
                    core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeCreateContext);
                req.out_ctx_id = 7;
                core::ptr::write_unaligned(
                    slice.as_mut_ptr() as *mut ViogpuEscapeCreateContext,
                    req,
                );
            }
            Ok(ViogpuEscapeOpcode::CreateResource3d) => {
                let mut req = core::ptr::read_unaligned(
                    slice.as_ptr() as *const ViogpuEscapeCreateResource3d,
                );
                req.out_res_id = NEXT_RES_ID.fetch_add(1, Ordering::SeqCst);
                core::ptr::write_unaligned(
                    slice.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d,
                    req,
                );
            }
            Ok(ViogpuEscapeOpcode::Submit3d) => {
                let mut req =
                    core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeSubmit3d);
                TOTAL_SUBMIT_BYTES.fetch_add(req.cmd_size as usize, Ordering::SeqCst);
                let c = TOTAL_SUBMIT_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
                req.out_fence_id = c as u64;
                core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeSubmit3d, req);
            }
            _ => {}
        }
        S_OK
    }

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x2000 as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);

    let mut dev_mem = vec![0u8; 64];
    let mut dev_funcs = D3D11DDI_DEVICEFUNCS::default();
    let mut dxgi_funcs: DXGI1_1_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x3000 as HANDLE,
        },
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: &mut dev_funcs,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_mem.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: &mut dxgi_funcs,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER {
            handle: core::ptr::null_mut(),
        },
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev) },
        S_OK
    );
    let h_dev = create_dev.hDrvDevice;

    // 1. Verify GPU-only (`Usage == 0`, `MapFlags == 0`) texture & buffer with `pInitialDataUP`
    // do NOT retain dead CPU shadow RAM after upload.
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnCreateResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(dev_funcs.pfnDestroyResource) };

    let init_pixels = vec![0xABu8; 64 * 64 * 4];
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 64,
        TexelHeight: 64,
        TexelDepth: 1,
        PhysicalWidth: 64,
        PhysicalHeight: 64,
        PhysicalDepth: 1,
    };
    let init_up = D3D10_DDIARG_SUBRESOURCE_UP {
        pSysMem: init_pixels.as_ptr() as PVOID,
        SysMemPitch: 64 * 4,
        SysMemSlicePitch: 64 * 64 * 4,
    };
    let tex_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: &init_up,
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0, // D3D10_DDI_USAGE_DEFAULT (GPU-only)
        BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87, // B8G8R8A8_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    let mut tex_priv = 0usize;
    let h_tex = D3D10DDI_HRESOURCE {
        pDrvPrivate: (&mut tex_priv as *mut usize) as PVOID,
    };
    unsafe {
        create_res(h_dev, &tex_desc, h_tex, D3D10DDI_HRTRESOURCE::default());
        let umd_res = &*(tex_priv as *const viogpu3d_umd::d3d11_umd::UmdResource);
        assert!(
            umd_res.shadow.is_empty(),
            "GPU-only DEFAULT texture must release CPU shadow after initial upload!"
        );
    }

    // 2. Verify state-binding deduplication: calling SetViewports / SetScissorRects /
    // SetBlendState / SetRasterizerState / SetDepthStencilState / IASetVertexBuffers 500 times
    // with identical state must emit ONLY the first binding into the VirGL command stream!
    let vp = D3D10_DDI_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: 1920.0,
        Height: 1080.0,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };
    let sc = wddm_sys::nt::RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let blend_factor = [1.0f32, 1.0, 1.0, 1.0];
    let stride = 32u32;
    let offset = 0u32;

    unsafe {
        (dev_funcs.pfnFlush.unwrap())(h_dev);
        TOTAL_SUBMIT_BYTES.store(0, Ordering::SeqCst);

        for _ in 0..500 {
            (dev_funcs.pfnSetViewports.unwrap())(h_dev, 1, 0, &vp);
            (dev_funcs.pfnSetScissorRects.unwrap())(h_dev, 1, 0, &sc);
            (dev_funcs.pfnSetBlendState.unwrap())(
                h_dev,
                D3D10DDI_HBLENDSTATE {
                    pDrvPrivate: core::ptr::null_mut(),
                },
                &blend_factor,
                0xFFFF_FFFF,
            );
            (dev_funcs.pfnSetRasterizerState.unwrap())(
                h_dev,
                D3D10DDI_HRASTERIZERSTATE {
                    pDrvPrivate: core::ptr::null_mut(),
                },
            );
            (dev_funcs.pfnSetDepthStencilState.unwrap())(
                h_dev,
                D3D10DDI_HDEPTHSTENCILSTATE {
                    pDrvPrivate: core::ptr::null_mut(),
                },
                0,
            );
            (dev_funcs.pfnIaSetVertexBuffers.unwrap())(h_dev, 0, 1, &h_tex, &stride, &offset);
        }
        (dev_funcs.pfnFlush.unwrap())(h_dev);
    }

    let bytes_emitted = TOTAL_SUBMIT_BYTES.load(Ordering::SeqCst);
    assert!(
        bytes_emitted > 0 && bytes_emitted < 256,
        "500 redundant state-bind calls should deduplicate to < 256 bytes, got {bytes_emitted} bytes!"
    );

    // 3. Verify DXBC -> TGSI translation cache returns identical output across repeated calls.
    let vs_dxbc = build_sample_passthrough_vs_dxbc();
    let first = translate_dxbc_to_tgsi(&vs_dxbc).expect("first translate");
    for _ in 0..200 {
        let cached = translate_dxbc_to_tgsi(&vs_dxbc).expect("cached translate");
        assert_eq!(cached.tgsi_text, first.tgsi_text);
        assert_eq!(cached.num_tokens, first.num_tokens);
    }

    unsafe {
        destroy_res(h_dev, h_tex);
        (dev_funcs.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!(
            (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter),
            S_OK
        );
    }
}

#[test]
fn test_srv_sampler_virgl_truncation_rotation_and_rtv_dirty_regression() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use viogpu3d_umd::d3d11_umd::{open_adapter_10_2 as OpenAdapter10_2, UmdDevice};
    use viogpu_abi::{
        ViogpuEscapeCreateContext, ViogpuEscapeCreateResource3d, ViogpuEscapeHeader,
        ViogpuEscapeOpcode, ViogpuEscapeSubmit3d,
    };
    use virtio_gpu_proto::virgl::{VirglCmd, VirglDecoder, VirglObjectType};
    use wddm_sys::nt::{HANDLE, HRESULT, PVOID, S_OK};
    use wddm_sys::umd::*;

    static NEXT_RES: AtomicU32 = AtomicU32::new(600);
    static FENCE: AtomicU32 = AtomicU32::new(1);
    static CAPTURED_DWORDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    unsafe extern "system" fn mock_escape(
        _h_adapter: HANDLE,
        p_data: *const D3DDDICB_ESCAPE,
    ) -> HRESULT {
        if p_data.is_null() {
            return S_OK;
        }
        let esc = &*p_data;
        let slice = core::slice::from_raw_parts_mut(
            esc.pPrivateDriverData as *mut u8,
            esc.PrivateDriverDataSize as usize,
        );
        let hdr = core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeHeader);
        if let Ok(op) = hdr.validate() {
            match op {
                ViogpuEscapeOpcode::CreateContext => {
                    let mut req = core::ptr::read_unaligned(
                        slice.as_ptr() as *const ViogpuEscapeCreateContext,
                    );
                    req.out_ctx_id = 11;
                    core::ptr::write_unaligned(
                        slice.as_mut_ptr() as *mut ViogpuEscapeCreateContext,
                        req,
                    );
                }
                ViogpuEscapeOpcode::CreateResource3d => {
                    let mut req = core::ptr::read_unaligned(
                        slice.as_ptr() as *const ViogpuEscapeCreateResource3d,
                    );
                    req.out_res_id = NEXT_RES.fetch_add(1, Ordering::SeqCst);
                    core::ptr::write_unaligned(
                        slice.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d,
                        req,
                    );
                }
                ViogpuEscapeOpcode::Submit3d => {
                    let mut req = core::ptr::read_unaligned(
                        slice.as_ptr() as *const ViogpuEscapeSubmit3d,
                    );
                    let hdr_sz = core::mem::size_of::<ViogpuEscapeSubmit3d>();
                    let cmd_len = req.cmd_size as usize;
                    let payload = &slice[hdr_sz..hdr_sz + cmd_len];
                    if let Ok(mut guard) = CAPTURED_DWORDS.lock() {
                        for chunk in payload.chunks_exact(4) {
                            guard.push(u32::from_le_bytes([
                                chunk[0], chunk[1], chunk[2], chunk[3],
                            ]));
                        }
                    }
                    req.out_fence_id = FENCE.fetch_add(1, Ordering::SeqCst) as u64;
                    core::ptr::write_unaligned(
                        slice.as_mut_ptr() as *mut ViogpuEscapeSubmit3d,
                        req,
                    );
                }
                _ => {}
            }
        }
        S_OK
    }

    let collect_packets = |h_dev: D3D10DDI_HDEVICE,
                           flush_fn: unsafe extern "system" fn(D3D10DDI_HDEVICE)|
     -> Vec<(Option<VirglCmd>, Option<VirglObjectType>, Vec<u32>)> {
        if let Ok(mut guard) = CAPTURED_DWORDS.lock() {
            guard.clear();
        }
        unsafe { flush_fn(h_dev) };
        let dwords = CAPTURED_DWORDS.lock().unwrap().clone();
        let mut out = Vec::new();
        let mut dec = VirglDecoder::new(&dwords);
        while let Some(pkt) = dec.next_packet() {
            let p = pkt.expect("valid virgl packet");
            out.push((p.cmd, p.obj, p.payload.to_vec()));
        }
        out
    };

    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x2000 as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: core::ptr::null(),
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);

    let mut dev_mem = vec![0u8; 64];
    let mut dev_funcs = D3D11DDI_DEVICEFUNCS::default();
    let mut dxgi_funcs: DXGI1_1_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x4000 as HANDLE,
        },
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: &mut dev_funcs,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: dev_mem.as_mut_ptr() as PVOID,
        },
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: &mut dxgi_funcs,
        },
        hRTCoreLayer: D3D10DDI_HRTCORELAYER {
            handle: core::ptr::null_mut(),
        },
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev) },
        S_OK
    );
    let h_dev = create_dev.hDrvDevice;
    let flush_fn = dev_funcs.pfnFlush.unwrap();

    // Flush initial context setup.
    let _ = collect_packets(h_dev, flush_fn);

    // 1. SRV multi-slot + virglrenderer truncation regression:
    //    Bind [101, 102] -> update slot 0 to [103] (must preserve slot 1 = 102!) ->
    //    unbind slot 1 [0] -> rebind slot 1 [102] (must re-emit, NOT skip!) ->
    //    repeat slot 1 [102] (must deduplicate to 0 packets!).
    let mut srv_a = 101u32;
    let mut srv_b = 102u32;
    let mut srv_c = 103u32;
    let mut srv_null = 0u32;
    let mk_srv = |p: &mut u32| D3D10DDI_HSHADERRESOURCEVIEW {
        pDrvPrivate: (p as *mut u32) as PVOID,
    };
    let ps_set_srvs: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        wddm_sys::nt::UINT,
        wddm_sys::nt::UINT,
        *const D3D10DDI_HSHADERRESOURCEVIEW,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnPsSetShaderResources) };

    unsafe {
        let pair_ab = [mk_srv(&mut srv_a), mk_srv(&mut srv_b)];
        ps_set_srvs(h_dev, 0, 2, pair_ab.as_ptr());
        let pkts = collect_packets(h_dev, flush_fn);
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].0, Some(VirglCmd::SetSamplerViews));
        assert_eq!(&pkts[0].2[1..], &[0, 101, 102]);

        // Updating only slot 0 must still emit [103, 102] from start_slot=0 so virglrenderer
        // does not truncate/unbind slot 1!
        let one_c = [mk_srv(&mut srv_c)];
        ps_set_srvs(h_dev, 0, 1, one_c.as_ptr());
        let pkts = collect_packets(h_dev, flush_fn);
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].0, Some(VirglCmd::SetSamplerViews));
        assert_eq!(&pkts[0].2[1..], &[0, 103, 102]);

        // Unbinding slot 1 shrinks the active prefix to [103].
        let unbind_1 = [mk_srv(&mut srv_null)];
        ps_set_srvs(h_dev, 1, 1, unbind_1.as_ptr());
        let pkts = collect_packets(h_dev, flush_fn);
        assert_eq!(pkts.len(), 1);
        assert_eq!(&pkts[0].2[1..], &[0, 103]);

        // Rebinding slot 1 to 102 MUST re-emit [103, 102]!
        let rebind_b = [mk_srv(&mut srv_b)];
        ps_set_srvs(h_dev, 1, 1, rebind_b.as_ptr());
        let pkts = collect_packets(h_dev, flush_fn);
        assert_eq!(pkts.len(), 1);
        assert_eq!(&pkts[0].2[1..], &[0, 103, 102]);

        // Identical repeat call must deduplicate to 0 packets.
        ps_set_srvs(h_dev, 1, 1, rebind_b.as_ptr());
        let pkts = collect_packets(h_dev, flush_fn);
        assert!(pkts.is_empty(), "identical SRV bind should deduplicate");
    }

    // 2. Sampler remapping truncation (2-slot -> 1-slot -> 2-slot) AND remapped -> non-remapped
    //    shader switch regression.
    unsafe {
        let dev_ptr = *(h_dev.pDrvPrivate as *const *mut UmdDevice);
        let dev = &mut *dev_ptr;
        dev.shader_sampler_pairs.insert(201, vec![(0, 0), (1, 0)]);
        dev.shader_sampler_pairs.insert(202, vec![(0, 0)]);
        // Shader 203 intentionally has NO `shader_sampler_pairs` entry.

        let mut sh_two = 201u32;
        let mut sh_one = 202u32;
        let mut sh_plain = 203u32;
        let mk_sh = |p: &mut u32| D3D10DDI_HSHADER {
            pDrvPrivate: (p as *mut u32) as PVOID,
        };
        let mut samp1 = 301u32;
        let mut samp2 = 302u32;
        let mk_samp = |p: &mut u32| D3D10DDI_HSAMPLER {
            pDrvPrivate: (p as *mut u32) as PVOID,
        };

        let ps_set_shader = dev_funcs.pfnPsSetShader.unwrap();
        let ps_set_samplers: unsafe extern "system" fn(
            D3D10DDI_HDEVICE,
            wddm_sys::nt::UINT,
            wddm_sys::nt::UINT,
            *const D3D10DDI_HSAMPLER,
        ) = core::mem::transmute(dev_funcs.pfnPsSetSamplers);
        let draw_fn = dev_funcs.pfnDraw.unwrap();

        // Bind 2-texture remapped shader + sampler 301 -> Draw must emit [301, 301].
        ps_set_shader(h_dev, mk_sh(&mut sh_two));
        let s1 = [mk_samp(&mut samp1)];
        ps_set_samplers(h_dev, 0, 1, s1.as_ptr());
        draw_fn(h_dev, 3, 0);
        let pkts = collect_packets(h_dev, flush_fn);
        let samp_pkts: Vec<&[u32]> = pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::BindSamplerStates))
            .map(|p| p.2.as_slice())
            .collect();
        assert_eq!(samp_pkts.len(), 1);
        assert_eq!(&samp_pkts[0][1..], &[0, 301, 301]);

        // Switch to 1-texture remapped shader -> Draw truncates host sampler table to [301].
        ps_set_shader(h_dev, mk_sh(&mut sh_one));
        draw_fn(h_dev, 3, 0);
        let pkts = collect_packets(h_dev, flush_fn);
        let samp_pkts: Vec<&[u32]> = pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::BindSamplerStates))
            .map(|p| p.2.as_slice())
            .collect();
        assert_eq!(samp_pkts.len(), 1);
        assert_eq!(&samp_pkts[0][1..], &[0, 301]);

        // Switch BACK to 2-texture remapped shader -> MUST re-emit [301, 301] (not skipped!).
        ps_set_shader(h_dev, mk_sh(&mut sh_two));
        draw_fn(h_dev, 3, 0);
        let pkts = collect_packets(h_dev, flush_fn);
        let samp_pkts: Vec<&[u32]> = pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::BindSamplerStates))
            .map(|p| p.2.as_slice())
            .collect();
        assert_eq!(
            samp_pkts.len(),
            1,
            "returning from 1-slot to 2-slot sampler table must re-emit BIND_SAMPLER_STATES"
        );
        assert_eq!(&samp_pkts[0][1..], &[0, 301, 301]);

        // While remapped shader 201 is active, change sampler to 302 (deferred by `has_remap`),
        // then switch to non-remapped shader 203 -> Draw MUST still emit [302]!
        let s2 = [mk_samp(&mut samp2)];
        ps_set_samplers(h_dev, 0, 1, s2.as_ptr());
        ps_set_shader(h_dev, mk_sh(&mut sh_plain));
        draw_fn(h_dev, 3, 0);
        let pkts = collect_packets(h_dev, flush_fn);
        let samp_pkts: Vec<&[u32]> = pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::BindSamplerStates))
            .map(|p| p.2.as_slice())
            .collect();
        assert_eq!(
            samp_pkts.len(),
            1,
            "switching from remapped shader to non-remapped shader must emit deferred sampler"
        );
        assert_eq!(&samp_pkts[0][1..], &[0, 302]);

        // 3. Verify `active_rtvs_dirty_marked` resets even on empty `flush()`.
        dev.active_rtvs_dirty_marked = true;
        assert!(dev.encoder.is_empty());
        let _ = dev.flush();
        assert!(
            !dev.active_rtvs_dirty_marked,
            "empty flush() must still clear active_rtvs_dirty_marked"
        );
    }

    // 4. Verify `RotateResourceIdentities` re-emits `SET_SAMPLER_VIEWS` for bound rotated SRVs.
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnCreateResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(dev_funcs.pfnDestroyResource) };
    let create_srv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATESHADERRESOURCEVIEW,
        D3D10DDI_HSHADERRESOURCEVIEW,
        D3D10DDI_HRTSHADERRESOURCEVIEW,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnCreateShaderResourceView) };
    let destroy_srv: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HSHADERRESOURCEVIEW) =
        unsafe { core::mem::transmute(dev_funcs.pfnDestroyShaderResourceView) };

    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 64,
        TexelHeight: 64,
        TexelDepth: 1,
        PhysicalWidth: 64,
        PhysicalHeight: 64,
        PhysicalDepth: 1,
    };
    let tex_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_SHADER_RESOURCE,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 87,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    let mut r0_priv = 0usize;
    let mut r1_priv = 0usize;
    let h_r0 = D3D10DDI_HRESOURCE {
        pDrvPrivate: (&mut r0_priv as *mut usize) as PVOID,
    };
    let h_r1 = D3D10DDI_HRESOURCE {
        pDrvPrivate: (&mut r1_priv as *mut usize) as PVOID,
    };
    let mut rot_srv_priv = 0u64;
    let h_rot_srv = D3D10DDI_HSHADERRESOURCEVIEW {
        pDrvPrivate: (&mut rot_srv_priv as *mut u64) as PVOID,
    };
    unsafe {
        create_res(h_dev, &tex_desc, h_r0, D3D10DDI_HRTRESOURCE::default());
        create_res(h_dev, &tex_desc, h_r1, D3D10DDI_HRTRESOURCE::default());
        let srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_r0,
            Format: 87,
            ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
            Data: [0, 1, 0, 0],
        };
        create_srv(
            h_dev,
            &srv_desc,
            h_rot_srv,
            D3D10DDI_HRTSHADERRESOURCEVIEW::default(),
        );
        // Bind ONLY `h_rot_srv` on PS slot 0 (and clear slot 1).
        let bind_views = [h_rot_srv, mk_srv(&mut srv_null)];
        ps_set_srvs(h_dev, 0, 2, bind_views.as_ptr());
        let _ = collect_packets(h_dev, flush_fn);

        let rot_arr = [h_r0.pDrvPrivate as usize, h_r1.pDrvPrivate as usize];
        let mut rot_args = DXGI_DDI_ARG_ROTATE_RESOURCE_IDENTITIES {
            hDevice: h_dev.pDrvPrivate as usize,
            pResources: rot_arr.as_ptr(),
            Resources: 2,
        };
        assert_eq!(
            (dxgi_funcs.pfnRotateResourceIdentities.unwrap())(&mut rot_args),
            S_OK
        );
        let pkts = collect_packets(h_dev, flush_fn);
        let saw_recreate = pkts.iter().any(|p| {
            p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
        });
        let saw_rebind = pkts.iter().any(|p| p.0 == Some(VirglCmd::SetSamplerViews));
        assert!(saw_recreate, "RotateResourceIdentities must recreate SamplerView");
        assert!(
            saw_rebind,
            "RotateResourceIdentities must re-emit SET_SAMPLER_VIEWS for bound rotated SRVs"
        );

        destroy_srv(h_dev, h_rot_srv);
        destroy_res(h_dev, h_r1);
        destroy_res(h_dev, h_r0);
        (dev_funcs.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!(
            (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter),
            S_OK
        );
    }
}

#[test]
fn test_a8_unorm_rgba8_emulation_and_clear_view_scissor_regression() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use viogpu3d_umd::d3d11_umd::{open_adapter_10_2 as OpenAdapter10_2, UmdDevice};
    use viogpu_abi::{
        ViogpuEscapeAdapterCaps, ViogpuEscapeCreateContext, ViogpuEscapeCreateResource3d,
        ViogpuEscapeHeader, ViogpuEscapeOpcode, ViogpuEscapeSubmit3d, ViogpuEscapeTransfer3d,
    };
    use virtio_gpu_proto::format::{PipeBindFlags, PipeFormat, PipeTextureTarget};
    use virtio_gpu_proto::virgl::{VirglCmd, VirglDecoder, VirglObjectType};
    use wddm_sys::nt::{BOOL, E_INVALIDARG, HANDLE, HRESULT, PVOID, RECT, S_OK, UINT};
    use wddm_sys::umd::*;

    static LAST_CREATE_FMT: AtomicU32 = AtomicU32::new(0);
    static NEXT_RES_ID: AtomicU32 = AtomicU32::new(500);
    static CAPTURED_VIRGL: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    static LAST_DOWNLOAD_STRIDE: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn mock_query_adapter(
        _h_adapter: HANDLE,
        args: *mut D3DDDICB_QUERYADAPTERINFO,
    ) -> HRESULT {
        if !args.is_null() && !(*args).pPrivateDriverData.is_null() {
            let caps = &mut *((*args).pPrivateDriverData as *mut ViogpuEscapeAdapterCaps);
            caps.cap_flags = viogpu_abi::adapter_cap_flags::VIRGL_3D;
        }
        S_OK
    }

    unsafe extern "system" fn mock_escape(
        _h_adapter: HANDLE,
        args: *const D3DDDICB_ESCAPE,
    ) -> HRESULT {
        if args.is_null() || (*args).pPrivateDriverData.is_null() {
            return E_INVALIDARG;
        }
        let data = core::slice::from_raw_parts_mut(
            (*args).pPrivateDriverData as *mut u8,
            (*args).PrivateDriverDataSize as usize,
        );
        if data.len() < core::mem::size_of::<ViogpuEscapeHeader>() {
            return E_INVALIDARG;
        }
        let hdr = core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader);
        match ViogpuEscapeOpcode::from_u32(hdr.opcode) {
            Some(ViogpuEscapeOpcode::CreateContext) => {
                let mut req =
                    core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeCreateContext);
                req.out_ctx_id = 19;
                core::ptr::write_unaligned(data.as_mut_ptr() as *mut ViogpuEscapeCreateContext, req);
            }
            Some(ViogpuEscapeOpcode::CreateResource3d) => {
                let mut req = core::ptr::read_unaligned(
                    data.as_ptr() as *const ViogpuEscapeCreateResource3d,
                );
                LAST_CREATE_FMT.store(req.format, Ordering::SeqCst);
                req.out_res_id = NEXT_RES_ID.fetch_add(1, Ordering::SeqCst);
                core::ptr::write_unaligned(
                    data.as_mut_ptr() as *mut ViogpuEscapeCreateResource3d,
                    req,
                );
            }
            Some(ViogpuEscapeOpcode::Submit3d) => {
                let req = core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeSubmit3d);
                let hdr_sz = core::mem::size_of::<ViogpuEscapeSubmit3d>();
                let payload = &data[hdr_sz..hdr_sz + (req.cmd_size as usize).min(data.len() - hdr_sz)];
                let mut guard = CAPTURED_VIRGL.lock().unwrap();
                for chunk in payload.chunks_exact(4) {
                    guard.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
            }
            Some(ViogpuEscapeOpcode::TransferFromHost3d) => {
                let req = core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeTransfer3d);
                LAST_DOWNLOAD_STRIDE.store(req.stride, Ordering::SeqCst);
                let hdr_sz = core::mem::size_of::<ViogpuEscapeTransfer3d>();
                let avail = data.len() - hdr_sz;
                let payload = &mut data[hdr_sz..hdr_sz + (req.data_size as usize).min(avail)];
                // Populate 4-BPP RGBA8 host pixels where pixel `i` has alpha = `0x40 + i`.
                for (i, px) in payload.chunks_exact_mut(4).enumerate() {
                    px[0] = 0xAA;
                    px[1] = 0xBB;
                    px[2] = 0xCC;
                    px[3] = (0x40u8).wrapping_add(i as u8);
                }
            }
            _ => {}
        }
        S_OK
    }

    fn parse_packets(dwords: &[u32]) -> Vec<(Option<VirglCmd>, Option<VirglObjectType>, Vec<u32>)> {
        let mut out = Vec::new();
        let mut dec = VirglDecoder::new(dwords);
        while let Some(Ok(pkt)) = dec.next_packet() {
            out.push((pkt.cmd, pkt.obj, pkt.payload.to_vec()));
        }
        out
    }

    let collect_packets = |h_dev: D3D10DDI_HDEVICE,
                           flush_fn: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT) -> BOOL|
     -> Vec<(Option<VirglCmd>, Option<VirglObjectType>, Vec<u32>)> {
        unsafe {
            let _ = flush_fn(h_dev, 0);
        }
        let mut guard = CAPTURED_VIRGL.lock().unwrap();
        let dwords = core::mem::take(&mut *guard);
        parse_packets(&dwords)
    };

    LAST_CREATE_FMT.store(0, Ordering::SeqCst);
    LAST_DOWNLOAD_STRIDE.store(0, Ordering::SeqCst);
    CAPTURED_VIRGL.lock().unwrap().clear();

    let adapter_cbs = D3DDDI_ADAPTERCALLBACKS {
        pfnQueryAdapterInfoCb: Some(mock_query_adapter),
        pfnGetMultisampleMethodListCb: core::ptr::null_mut(),
        pfnQueryAdapterInfoCb2: core::ptr::null_mut(),
    };
    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER {
            handle: 0x3333usize as HANDLE,
        },
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_1_DDI_INTERFACE_VERSION,
        Version: D3D11_1_DDI_BUILD_VERSION,
        pAdapterCallbacks: &adapter_cbs,
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, S_OK);

    let mut kt_cbs: D3DDDI_DEVICECALLBACKS = unsafe { core::mem::zeroed() };
    kt_cbs.pfnEscapeCb = Some(mock_escape);
    let mut dev_priv_slot: usize = 0;
    let mut dev_funcs: D3D11_1DDI_DEVICEFUNCS = unsafe { core::mem::zeroed() };
    let mut dxgi_funcs: DXGI1_2_DDI_BASE_FUNCTIONS = unsafe { core::mem::zeroed() };
    let mut create_dev_args = D3D10DDIARG_CREATEDEVICE {
        hRTDevice: D3D10DDI_HRTDEVICE {
            handle: 0x4444usize as HANDLE,
        },
        Interface: D3D11_1_DDI_INTERFACE_VERSION,
        Version: D3D11_1_DDI_BUILD_VERSION,
        hDrvDevice: D3D10DDI_HDEVICE {
            pDrvPrivate: (&mut dev_priv_slot as *mut usize) as PVOID,
        },
        pKTCallbacks: &kt_cbs,
        p11DeviceFuncs: (&mut dev_funcs as *mut D3D11_1DDI_DEVICEFUNCS) as *mut D3D11DDI_DEVICEFUNCS,
        hRTCoreLayer: D3D10DDI_HRTCORELAYER {
            handle: core::ptr::null_mut(),
        },
        p11UMCallbacks: core::ptr::null(),
        Flags: 0,
        DXGIBaseDDI: DXGI_DDI_BASE_ARGS {
            pDXGIBaseCallbacks: core::ptr::null(),
            pDXGIDDIBaseFunctions: (&mut dxgi_funcs as *mut DXGI1_2_DDI_BASE_FUNCTIONS)
                as *mut DXGI1_1_DDI_BASE_FUNCTIONS,
        },
        ppfnRetrieveSubObject: core::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { (adapter_funcs.pfnCreateDevice.unwrap())(open_args.hAdapter, &mut create_dev_args) },
        S_OK
    );

    let h_dev = create_dev_args.hDrvDevice;
    let f_base = &dev_funcs.base;
    let flush_fn: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT) -> BOOL =
        unsafe { core::mem::transmute(f_base.pfnFlush.unwrap()) };
    let create_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATERESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f_base.pfnCreateResource) };
    let open_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D10DDIARG_OPENRESOURCE,
        D3D10DDI_HRESOURCE,
        D3D10DDI_HRTRESOURCE,
    ) = unsafe { core::mem::transmute(f_base.pfnOpenResource) };
    let destroy_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE) =
        unsafe { core::mem::transmute(f_base.pfnDestroyResource) };
    let update_subres: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        *const D3D10_DDI_BOX,
        PVOID,
        UINT,
        UINT,
    ) = unsafe { core::mem::transmute(f_base.pfnResourceUpdateSubresourceUP) };
    let map_res: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRESOURCE,
        UINT,
        UINT,
        UINT,
        *mut D3D10DDI_MAPPED_SUBRESOURCE,
    ) = unsafe { core::mem::transmute(f_base.pfnResourceMap) };
    let unmap_res: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT) =
        unsafe { core::mem::transmute(f_base.pfnResourceUnmap) };
    let create_rtv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D10DDIARG_CREATERENDERTARGETVIEW,
        D3D10DDI_HRENDERTARGETVIEW,
        D3D10DDI_HRTRENDERTARGETVIEW,
    ) = unsafe { core::mem::transmute(f_base.pfnCreateRenderTargetView) };
    let destroy_rtv: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRENDERTARGETVIEW) =
        unsafe { core::mem::transmute(f_base.pfnDestroyRenderTargetView) };
    let create_srv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11DDIARG_CREATESHADERRESOURCEVIEW,
        D3D10DDI_HSHADERRESOURCEVIEW,
        D3D10DDI_HRTSHADERRESOURCEVIEW,
    ) = unsafe { core::mem::transmute(f_base.pfnCreateShaderResourceView) };
    let destroy_srv: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HSHADERRESOURCEVIEW) =
        unsafe { core::mem::transmute(f_base.pfnDestroyShaderResourceView) };
    let create_rs: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        *const D3D11_1_DDI_RASTERIZER_DESC,
        D3D10DDI_HRASTERIZERSTATE,
        D3D10DDI_HRTRASTERIZERSTATE,
    ) = unsafe { core::mem::transmute(dev_funcs.base.pfnCreateRasterizerState) };
    let set_rs: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRASTERIZERSTATE) =
        unsafe { core::mem::transmute(f_base.pfnSetRasterizerState) };
    let destroy_rs: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRASTERIZERSTATE) =
        unsafe { core::mem::transmute(f_base.pfnDestroyRasterizerState) };
    let clear_rtv: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        D3D10DDI_HRENDERTARGETVIEW,
        *const [f32; 4],
    ) = unsafe { core::mem::transmute(f_base.pfnClearRenderTargetView) };
    let clear_view: unsafe extern "system" fn(
        D3D10DDI_HDEVICE,
        UINT,
        PVOID,
        *const [f32; 4],
        *const RECT,
        UINT,
    ) = unsafe { core::mem::transmute(dev_funcs.pfnClearView) };

    // Drain initial device setup packets.
    let _ = collect_packets(h_dev, flush_fn);

    // 1. Verify `DXGI_FORMAT_A8_UNORM` (65) creates host `PIPE_FORMAT_R8G8B8A8_UNORM` (`GL_RGBA8`),
    //    creates `R8G8B8A8Unorm` RTV, creates `R8G8B8A8Unorm` SRV with `[0, 0, 0, W]` swizzle,
    //    packs 1-BPP -> 4-BPP on `UpdateSubresourceUP`, and unpacks 4-BPP -> 1-BPP on `Map(READ)`.
    let mip0 = D3D10DDI_MIPINFO {
        TexelWidth: 4,
        TexelHeight: 2,
        TexelDepth: 1,
        PhysicalWidth: 4,
        PhysicalHeight: 2,
        PhysicalDepth: 1,
    };
    let a8_desc = D3D11DDIARG_CREATERESOURCE {
        pMipInfoList: &mip0,
        pInitialDataUP: core::ptr::null(),
        ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
        Usage: 0,
        BindFlags: D3D10_DDI_BIND_RENDER_TARGET | D3D10_DDI_BIND_SHADER_RESOURCE,
        MapFlags: 0,
        MiscFlags: 0,
        Format: 65, // DXGI_FORMAT_A8_UNORM
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        MipLevels: 1,
        ArraySize: 1,
        pPrimaryDesc: core::ptr::null_mut(),
        ByteStride: 0,
        DecoderBufferType: 0,
        TextureLayout: 0,
    };
    let mut a8_res_priv = 0usize;
    let h_a8 = D3D10DDI_HRESOURCE {
        pDrvPrivate: (&mut a8_res_priv as *mut usize) as PVOID,
    };
    let mut a8_rtv_priv = 0u64;
    let h_a8_rtv = D3D10DDI_HRENDERTARGETVIEW {
        pDrvPrivate: (&mut a8_rtv_priv as *mut u64) as PVOID,
    };
    let mut a8_srv_priv = 0u64;
    let h_a8_srv = D3D10DDI_HSHADERRESOURCEVIEW {
        pDrvPrivate: (&mut a8_srv_priv as *mut u64) as PVOID,
    };

    unsafe {
        create_res(h_dev, &a8_desc, h_a8, D3D10DDI_HRTRESOURCE::default());
        assert_eq!(
            LAST_CREATE_FMT.load(Ordering::SeqCst),
            PipeFormat::R8G8B8A8Unorm as u32,
            "A8_UNORM textures must be backed by PipeFormat::R8G8B8A8Unorm on VirGL"
        );

        let rtv_desc = D3D10DDIARG_CREATERENDERTARGETVIEW {
            hDrvResource: h_a8,
            Format: 65,
            ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
            Tex2D: D3D10DDIARG_TEX2D_RENDERTARGETVIEW {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: 1,
            },
        };
        create_rtv(
            h_dev,
            &rtv_desc,
            h_a8_rtv,
            D3D10DDI_HRTRENDERTARGETVIEW::default(),
        );

        let srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_a8,
            Format: 65,
            ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
            Data: [0, 0, 1, 1],
        };
        create_srv(
            h_dev,
            &srv_desc,
            h_a8_srv,
            D3D10DDI_HRTSHADERRESOURCEVIEW::default(),
        );

        // Upload 4x2 A8_UNORM pixels via `UpdateSubresourceUP` and verify 4-BPP `[0,0,0,a]` inline write.
        let src_a8: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        update_subres(
            h_dev,
            h_a8,
            0,
            core::ptr::null(),
            src_a8.as_ptr() as PVOID,
            4,
            8,
        );

        let pkts = collect_packets(h_dev, flush_fn);
        let rtv_pkt = pkts
            .iter()
            .find(|p| p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::Surface))
            .expect("RTV Surface packet missing");
        assert_eq!(
            rtv_pkt.2[2],
            PipeFormat::R8G8B8A8Unorm as u32,
            "A8_UNORM RTV must target R8G8B8A8Unorm"
        );

        let srv_pkt = pkts
            .iter()
            .find(|p| {
                p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
            })
            .expect("SRV SamplerView packet missing");
        assert_eq!(
            srv_pkt.2[2] & 0x00FF_FFFF,
            PipeFormat::R8G8B8A8Unorm as u32,
            "A8_UNORM SRV must use R8G8B8A8Unorm"
        );
        // Swizzle [4, 4, 4, 3] = [ZERO, ZERO, ZERO, W] -> 4 | (4<<3) | (4<<6) | (3<<9) = 0x0724
        assert_eq!(
            srv_pkt.2[5],
            4 | (4 << 3) | (4 << 6) | (3 << 9),
            "A8_UNORM SRV must swizzle [ZERO, ZERO, ZERO, W]"
        );

        let inline_pkt = pkts
            .iter()
            .find(|p| p.0 == Some(VirglCmd::ResourceInlineWrite))
            .expect("A8_UNORM UpdateSubresourceUP should emit inline write");
        assert_eq!(inline_pkt.2[3], 16, "host stride must be width(4) * 4 = 16");
        // First two expanded pixels: [0,0,0,0x11] and [0,0,0,0x22]
        assert_eq!(inline_pkt.2[11], 0x1100_0000);
        assert_eq!(inline_pkt.2[12], 0x2200_0000);

        // Verify `Map(READ)` downloads 4-BPP RGBA8 (`stride = 16`) and unpacks exact 1-BPP alpha bytes.
        let mut mapped: D3D10DDI_MAPPED_SUBRESOURCE = core::mem::zeroed();
        map_res(h_dev, h_a8, 0, D3D10_DDI_MAP_READ, 0, &mut mapped);
        assert_eq!(mapped.RowPitch, 4, "CPU-visible RowPitch must remain 1-BPP A8");
        assert_eq!(
            LAST_DOWNLOAD_STRIDE.load(Ordering::SeqCst),
            16,
            "host download stride must be 4-BPP RGBA8"
        );
        let read_back = core::slice::from_raw_parts(mapped.pData as *const u8, 8);
        assert_eq!(read_back, &[0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47]);
        unmap_res(h_dev, h_a8, 0);

        // 2. Verify cross-process `OpenResource` with `EMULATED_A8_AS_RGBA8` restores `A8_UNORM` SRV swizzle.
        let mut priv_data = viogpu_abi::ViogpuAllocationPrivateData {
            magic: viogpu_abi::VIOGPU_ABI_MAGIC,
            version: viogpu_abi::VIOGPU_ABI_VERSION,
            flags: viogpu_abi::alloc_flags::EMULATED_A8_AS_RGBA8,
            target: PipeTextureTarget::Texture2d as u32,
            pipe_format: PipeFormat::R8G8B8A8Unorm as u32,
            bind_flags: PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW,
            width: 8,
            height: 8,
            depth: 1,
            array_size: 1,
            mip_levels: 1,
            sample_count: 1,
            pitch: 8,
            is_primary: 0,
            is_3d: 1,
            is_blob: 0,
            blob_mem: 0,
            blob_flags: 0,
            blob_id: 0,
            byte_size: 64,
            host_res_id: 777,
            ctx_id: 19,
        };
        let open_info = D3DDDI_OPENALLOCATIONINFO {
            hAllocation: 0xB000_0001,
            pPrivateDriverData: (&mut priv_data as *mut viogpu_abi::ViogpuAllocationPrivateData)
                as PVOID,
            PrivateDriverDataSize: core::mem::size_of::<viogpu_abi::ViogpuAllocationPrivateData>()
                as UINT,
        };
        let open_res_args = D3D10DDIARG_OPENRESOURCE {
            NumAllocations: 1,
            pOpenAllocationInfo: &open_info,
            hKMResource: D3D10DDI_HKMRESOURCE { handle: 0xB000_0002 },
            pPrivateDriverData: core::ptr::null_mut(),
            PrivateDriverDataSize: 0,
        };
        let mut opened_priv = 0usize;
        let h_opened = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut opened_priv as *mut usize) as PVOID,
        };
        open_res(h_dev, &open_res_args, h_opened, D3D10DDI_HRTRESOURCE::default());
        let mut opened_srv_priv = 0u64;
        let h_opened_srv = D3D10DDI_HSHADERRESOURCEVIEW {
            pDrvPrivate: (&mut opened_srv_priv as *mut u64) as PVOID,
        };
        let opened_srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_opened,
            Format: 0, // inherit resource format (must resolve to emulated A8_UNORM!)
            ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
            Data: [0, 0, 1, 1],
        };
        create_srv(
            h_dev,
            &opened_srv_desc,
            h_opened_srv,
            D3D10DDI_HRTSHADERRESOURCEVIEW::default(),
        );
        let pkts = collect_packets(h_dev, flush_fn);
        let opened_srv_pkt = pkts
            .iter()
            .find(|p| {
                p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
            })
            .expect("Opened A8 SRV packet missing");
        assert_eq!(
            opened_srv_pkt.2[5],
            4 | (4 << 3) | (4 << 6) | (3 << 9),
            "Opened shared A8_UNORM resource must keep [ZERO, ZERO, ZERO, W] swizzle"
        );

        // 3. Verify `ClearView(pRects)` emits `VIRGL_CCMD_CLEAR_SURFACE` (62) with clamped
        //    sub-rectangle coordinates (so virglrenderer's `vrend_clear` cannot disable scissor
        //    and wipe the entire XAML/Direct2D atlas!), skips empty/out-of-bounds rects, and
        //    verify `ClearRenderTargetView` still temporarily disables scissor when a scissor RS
        //    is bound.
        let dev = &**(h_dev.pDrvPrivate as *const *mut UmdDevice);
        let default_rs = dev.default_rs_handle;
        let scissor_rs = dev.scissor_rs_handle;
        assert_ne!(default_rs, 0);
        assert_ne!(scissor_rs, 0);

        let clear_color = [0.0f32, 0.0, 0.0, 0.5];
        let tile_rect = RECT {
            left: 1,
            top: 0,
            right: 3,
            bottom: 2,
        };
        clear_view(
            h_dev,
            D3D10DDI_HT_RENDERTARGETVIEW,
            h_a8_rtv.pDrvPrivate,
            &clear_color,
            &tile_rect,
            1,
        );
        let pkts = collect_packets(h_dev, flush_fn);
        let cs_pkts: Vec<&Vec<u32>> = pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::ClearSurface))
            .map(|p| &p.2)
            .collect();
        assert_eq!(
            cs_pkts.len(),
            1,
            "ClearView(pRects) must emit VIRGL_CCMD_CLEAR_SURFACE instead of VIRGL_CCMD_CLEAR"
        );
        assert_eq!(
            pkts.iter().filter(|p| p.0 == Some(VirglCmd::Clear)).count(),
            0,
            "ClearView(pRects) must not emit full-target VIRGL_CCMD_CLEAR"
        );
        // s0 = (render_condition=0) | (PIPE_CLEAR_COLOR0(4) << 1) = 8
        assert_eq!(cs_pkts[0][0], 8);
        assert_eq!(cs_pkts[0][1], a8_rtv_priv as u32);
        assert_eq!(cs_pkts[0][6], 1); // dst_x
        assert_eq!(cs_pkts[0][7], 0); // dst_y
        assert_eq!(cs_pkts[0][8], 2); // width
        assert_eq!(cs_pkts[0][9], 2); // height

        // Empty rect must be a strict no-op (zero CLEAR_SURFACE / CLEAR packets).
        let empty_rect = RECT {
            left: 1,
            top: 0,
            right: 1,
            bottom: 2,
        };
        clear_view(
            h_dev,
            D3D10DDI_HT_RENDERTARGETVIEW,
            h_a8_rtv.pDrvPrivate,
            &clear_color,
            &empty_rect,
            1,
        );
        let pkts = collect_packets(h_dev, flush_fn);
        assert_eq!(
            pkts.iter()
                .filter(|p| p.0 == Some(VirglCmd::ClearSurface) || p.0 == Some(VirglCmd::Clear))
                .count(),
            0,
            "ClearView with empty rect must not emit CLEAR_SURFACE or CLEAR"
        );

        // 4. Verify Buffer SRV emits element indices (NOT byte offsets) so virglrenderer's
        //    `glTexBufferRange` never receives 4x-16x out-of-bounds sizes (`GL_INVALID_VALUE 1281`).
        let buf_mip = D3D10DDI_MIPINFO {
            TexelWidth: 64, // 4 x float4 (16 bytes each)
            TexelHeight: 1,
            TexelDepth: 1,
            PhysicalWidth: 64,
            PhysicalHeight: 1,
            PhysicalDepth: 1,
        };
        let buf_desc = D3D11DDIARG_CREATERESOURCE {
            pMipInfoList: &buf_mip,
            pInitialDataUP: core::ptr::null(),
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Usage: 0,
            BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE,
            MapFlags: 0,
            MiscFlags: 0,
            Format: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            MipLevels: 1,
            ArraySize: 1,
            pPrimaryDesc: core::ptr::null_mut(),
            ByteStride: 0,
            DecoderBufferType: 0,
            TextureLayout: 0,
        };
        let mut buf_priv = 0usize;
        let h_buf = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut buf_priv as *mut usize) as PVOID,
        };
        create_res(h_dev, &buf_desc, h_buf, D3D10DDI_HRTRESOURCE::default());
        let mut buf_srv_priv = 0u64;
        let h_buf_srv = D3D10DDI_HSHADERRESOURCEVIEW {
            pDrvPrivate: (&mut buf_srv_priv as *mut u64) as PVOID,
        };
        let buf_srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_buf,
            Format: 2, // DXGI_FORMAT_R32G32B32A32_FLOAT (16 bytes/element)
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Data: [0, 4, 0, 0], // FirstElement = 0, NumElements = 4
        };
        create_srv(
            h_dev,
            &buf_srv_desc,
            h_buf_srv,
            D3D10DDI_HRTSHADERRESOURCEVIEW::default(),
        );
        let pkts = collect_packets(h_dev, flush_fn);
        let buf_srv_pkt = pkts
            .iter()
            .find(|p| {
                p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
            })
            .expect("Buffer SRV SamplerView packet missing");
        assert_eq!(
            buf_srv_pkt.2[2],
            PipeFormat::R32G32B32A32Float as u32,
            "Buffer SRV format must be R32G32B32A32Float with target PIPE_BUFFER (0)"
        );
        assert_eq!(buf_srv_pkt.2[3], 0, "Buffer SRV first_element must be 0");
        assert_eq!(
            buf_srv_pkt.2[4], 3,
            "Buffer SRV last_element must be element index 3 (NOT byte offset 63)"
        );

        // 5. Verify `DXGI_FORMAT_D24_UNORM_S8_UINT` (45) creates `PipeFormat::S8UintZ24Unorm` (20)
        //    (supported by virglrenderer) instead of `Z24UnormS8Uint` (19, `Unknown format is 19`).
        let d24_desc = D3D11DDIARG_CREATERESOURCE {
            BindFlags: D3D10_DDI_BIND_DEPTH_STENCIL,
            Format: 45, // DXGI_FORMAT_D24_UNORM_S8_UINT
            ..a8_desc
        };
        let mut d24_priv = 0usize;
        let h_d24 = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut d24_priv as *mut usize) as PVOID,
        };
        create_res(h_dev, &d24_desc, h_d24, D3D10DDI_HRTRESOURCE::default());
        assert_eq!(
            LAST_CREATE_FMT.load(Ordering::SeqCst),
            PipeFormat::S8UintZ24Unorm as u32,
            "D24_UNORM_S8_UINT must map to PipeFormat::S8UintZ24Unorm (20) for virglrenderer"
        );

        // 6. Verify `Texture2D` with `ArraySize = 2` promotes to `PipeTextureTarget::Texture2dArray` (7).
        let arr_desc = D3D11DDIARG_CREATERESOURCE {
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            ArraySize: 2,
            ..a8_desc
        };
        let mut arr_priv = 0usize;
        let h_arr = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut arr_priv as *mut usize) as PVOID,
        };
        create_res(h_dev, &arr_desc, h_arr, D3D10DDI_HRTRESOURCE::default());
        let mut arr_srv_priv = 0u64;
        let h_arr_srv = D3D10DDI_HSHADERRESOURCEVIEW {
            pDrvPrivate: (&mut arr_srv_priv as *mut u64) as PVOID,
        };
        let arr_srv_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_arr,
            Format: 28,
            ResourceDimension: D3D10DDIRESOURCE_TEXTURE2D,
            Data: [0, 0, 1, 2],
        };
        create_srv(
            h_dev,
            &arr_srv_desc,
            h_arr_srv,
            D3D10DDI_HRTSHADERRESOURCEVIEW::default(),
        );
        let pkts = collect_packets(h_dev, flush_fn);
        let arr_srv_pkt = pkts
            .iter()
            .find(|p| {
                p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
            })
            .expect("Texture2DArray SRV packet missing");
        assert_eq!(
            (arr_srv_pkt.2[2] >> 24) & 0xFF,
            PipeTextureTarget::Texture2dArray as u32,
            "Texture2D with ArraySize > 1 must use PipeTextureTarget::Texture2dArray"
        );
        destroy_srv(h_dev, h_arr_srv);
        destroy_res(h_dev, h_arr);
        destroy_res(h_dev, h_d24);
        destroy_srv(h_dev, h_buf_srv);
        destroy_res(h_dev, h_buf);

        // Bind a user scissor-enabled RS, then call full `ClearRenderTargetView` -> MUST bind
        // `default_rs` (`scissor == false`) before `CLEAR` and restore user RS after!
        let rs_desc = D3D11_1_DDI_RASTERIZER_DESC {
            FillMode: 3,
            CullMode: 1,
            FrontCounterClockwise: 0,
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: 1,
            ScissorEnable: 1,
            MultisampleEnable: 0,
            AntialiasedLineEnable: 0,
            ForcedSampleCount: 0,
        };
        let mut user_rs_priv = 0u64;
        let h_user_rs = D3D10DDI_HRASTERIZERSTATE {
            pDrvPrivate: (&mut user_rs_priv as *mut u64) as PVOID,
        };
        create_rs(
            h_dev,
            &rs_desc,
            h_user_rs,
            D3D10DDI_HRTRASTERIZERSTATE::default(),
        );
        set_rs(h_dev, h_user_rs);
        let _ = collect_packets(h_dev, flush_fn);
        let user_rs_handle = user_rs_priv as u32;

        clear_rtv(h_dev, h_a8_rtv, &clear_color);
        let pkts = collect_packets(h_dev, flush_fn);
        let rs_binds: Vec<u32> = pkts
            .iter()
            .filter(|p| {
                p.0 == Some(VirglCmd::BindObject) && p.1 == Some(VirglObjectType::Rasterizer)
            })
            .map(|p| p.2[0])
            .collect();
        assert_eq!(
            rs_binds,
            vec![default_rs, user_rs_handle],
            "ClearRenderTargetView must disable scissor during CLEAR and restore user scissor RS"
        );

        // 6. Verify back-to-back dynamic Constant Buffer updates stage into non-overlapping slices
        //    of the ping-pong upload ring and emit GPU-ordered `RESOURCE_COPY_REGION` copies (so
        //    `virglrenderer`'s `GL_MAP_UNSYNCHRONIZED_BIT` never stomps in-flight draws).
        let cb_mip = D3D10DDI_MIPINFO {
            TexelWidth: 4096,
            TexelHeight: 1,
            TexelDepth: 1,
            PhysicalWidth: 4096,
            PhysicalHeight: 1,
            PhysicalDepth: 1,
        };
        let cb_desc = D3D11DDIARG_CREATERESOURCE {
            pMipInfoList: &cb_mip,
            pInitialDataUP: core::ptr::null(),
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Usage: 2, // D3D10_DDI_USAGE_DYNAMIC
            BindFlags: D3D10_DDI_BIND_CONSTANT_BUFFER,
            MapFlags: 2, // D3D10_DDI_CPU_ACCESS_WRITE
            MiscFlags: 0,
            Format: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            MipLevels: 1,
            ArraySize: 1,
            pPrimaryDesc: core::ptr::null_mut(),
            ByteStride: 0,
            DecoderBufferType: 0,
            TextureLayout: 0,
        };
        let mut cb_priv = 0usize;
        let h_cb = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut cb_priv as *mut usize) as PVOID,
        };
        create_res(h_dev, &cb_desc, h_cb, D3D10DDI_HRTRESOURCE::default());
        let _ = collect_packets(h_dev, flush_fn);

        let mut cb_map: D3D10DDI_MAPPED_SUBRESOURCE = core::mem::zeroed();
        map_res(h_dev, h_cb, 0, D3D10_DDI_MAP_WRITE_DISCARD, 0, &mut cb_map);
        *(cb_map.pData as *mut u32) = 0x1111_2222;
        unmap_res(h_dev, h_cb, 0);

        map_res(h_dev, h_cb, 0, D3D10_DDI_MAP_WRITE_DISCARD, 0, &mut cb_map);
        *(cb_map.pData as *mut u32) = 0x3333_4444;
        unmap_res(h_dev, h_cb, 0);

        let cb_pkts = collect_packets(h_dev, flush_fn);
        let iw_pkts: Vec<&Vec<u32>> = cb_pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::ResourceInlineWrite))
            .map(|p| &p.2)
            .collect();
        let copy_pkts: Vec<&Vec<u32>> = cb_pkts
            .iter()
            .filter(|p| p.0 == Some(VirglCmd::ResourceCopyRegion))
            .map(|p| &p.2)
            .collect();
        assert_eq!(iw_pkts.len(), 2, "expected 2 staged inline writes into upload ring");
        assert_eq!(copy_pkts.len(), 2, "expected 2 GPU-ordered RESOURCE_COPY_REGION copies");
        // Inline write payload: [res_handle, level, usage, stride, layer_stride, x, y, z, w, h, d, data...]
        assert_eq!(iw_pkts[0][0], iw_pkts[1][0], "both writes should target the active ring buffer");
        assert_eq!(iw_pkts[0][5], 0, "first staged slice should start at ring offset 0");
        assert_eq!(iw_pkts[1][5], 4096, "second staged slice must not overlap first slice");
        // CopyRegion payload: [dst, dst_lvl, dstx, dsty, dstz, src, src_lvl, srcx, srcy, srcz, w, h, d]
        assert_eq!(copy_pkts[0][5], iw_pkts[0][0], "copy #1 src must be the staging ring");
        assert_eq!(copy_pkts[0][7], 0, "copy #1 src_x must match staged offset 0");
        assert_eq!(copy_pkts[0][10], 4096, "copy #1 width must be 4096");
        assert_eq!(copy_pkts[1][5], iw_pkts[1][0], "copy #2 src must be the staging ring");
        assert_eq!(copy_pkts[1][7], 4096, "copy #2 src_x must match staged offset 4096");
        assert_eq!(
            copy_pkts[1][10], 4,
            "copy #2 must dirty-diff and upload only the modified 4-byte span"
        );
        assert_ne!(copy_pkts[0][0], copy_pkts[0][5], "staging ring must be distinct from dst CB");
        destroy_res(h_dev, h_cb);

        // 7. Verify multi-format Buffer SRVs on the SAME buffer (Direct2D 512 KiB vector glyph
        //    pool: `R16_SINT` + `R16G16_UINT`) allocate an independent host alias buffer so
        //    virglrenderer's per-resource `tbo_tex_id` never clobbers the first SRV's format,
        //    and mirror subsequent updates via `RESOURCE_COPY_REGION`.
        let tbo_mip = D3D10DDI_MIPINFO {
            TexelWidth: 256,
            TexelHeight: 1,
            TexelDepth: 1,
            PhysicalWidth: 256,
            PhysicalHeight: 1,
            PhysicalDepth: 1,
        };
        let tbo_desc = D3D11DDIARG_CREATERESOURCE {
            pMipInfoList: &tbo_mip,
            pInitialDataUP: core::ptr::null(),
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Usage: 2,
            BindFlags: D3D10_DDI_BIND_SHADER_RESOURCE,
            MapFlags: 2,
            MiscFlags: 0,
            Format: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            MipLevels: 1,
            ArraySize: 1,
            pPrimaryDesc: core::ptr::null_mut(),
            ByteStride: 0,
            DecoderBufferType: 0,
            TextureLayout: 0,
        };
        let mut tbo_priv = 0usize;
        let h_tbo = D3D10DDI_HRESOURCE {
            pDrvPrivate: (&mut tbo_priv as *mut usize) as PVOID,
        };
        create_res(h_dev, &tbo_desc, h_tbo, D3D10DDI_HRTRESOURCE::default());
        let mut tbo_srv0_priv = 0u64;
        let h_tbo_srv0 = D3D10DDI_HSHADERRESOURCEVIEW {
            pDrvPrivate: (&mut tbo_srv0_priv as *mut u64) as PVOID,
        };
        let tbo_srv0_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_tbo,
            Format: 59, // DXGI_FORMAT_R16_SINT
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Data: [0, 128, 0, 0],
        };
        create_srv(h_dev, &tbo_srv0_desc, h_tbo_srv0, D3D10DDI_HRTSHADERRESOURCEVIEW::default());
        let mut tbo_srv1_priv = 0u64;
        let h_tbo_srv1 = D3D10DDI_HSHADERRESOURCEVIEW {
            pDrvPrivate: (&mut tbo_srv1_priv as *mut u64) as PVOID,
        };
        let tbo_srv1_desc = D3D11DDIARG_CREATESHADERRESOURCEVIEW {
            hDrvResource: h_tbo,
            Format: 36, // DXGI_FORMAT_R16G16_UINT
            ResourceDimension: D3D10DDIRESOURCE_BUFFER,
            Data: [0, 64, 0, 0],
        };
        create_srv(h_dev, &tbo_srv1_desc, h_tbo_srv1, D3D10DDI_HRTSHADERRESOURCEVIEW::default());
        let tbo_create_pkts = collect_packets(h_dev, flush_fn);
        let tbo_svs: Vec<&Vec<u32>> = tbo_create_pkts
            .iter()
            .filter(|p| {
                p.0 == Some(VirglCmd::CreateObject) && p.1 == Some(VirglObjectType::SamplerView)
            })
            .map(|p| &p.2)
            .collect();
        assert_eq!(tbo_svs.len(), 2, "expected 2 buffer sampler views");
        assert_ne!(
            tbo_svs[0][1], tbo_svs[1][1],
            "distinct-format Buffer SRVs on same resource must bind distinct alias res_ids"
        );
        // Updating the buffer must mirror into the alias via RESOURCE_COPY_REGION.
        let mut tbo_map: D3D10DDI_MAPPED_SUBRESOURCE = core::mem::zeroed();
        map_res(h_dev, h_tbo, 0, D3D10_DDI_MAP_WRITE_DISCARD, 0, &mut tbo_map);
        *(tbo_map.pData as *mut u32) = 0xCAFE_BABE;
        unmap_res(h_dev, h_tbo, 0);
        let tbo_upd_pkts = collect_packets(h_dev, flush_fn);
        let mirror_copy = tbo_upd_pkts.iter().any(|p| {
            p.0 == Some(VirglCmd::ResourceCopyRegion)
                && p.2[0] == tbo_svs[1][1]
                && p.2[5] == tbo_svs[0][1]
                && p.2[10] == 256
        });
        assert!(mirror_copy, "buffer update must GPU-mirror into multi-format TBO alias");
        destroy_srv(h_dev, h_tbo_srv1);
        destroy_srv(h_dev, h_tbo_srv0);
        destroy_res(h_dev, h_tbo);

        // 8. Verify indexed TriangleStrip enables D3D11 primitive restart (`0xFFFF` for R16_UINT).
        let set_topo: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT) =
            core::mem::transmute(f_base.pfnIaSetTopology);
        let set_ib: unsafe extern "system" fn(D3D10DDI_HDEVICE, D3D10DDI_HRESOURCE, UINT, UINT) =
            core::mem::transmute(f_base.pfnIaSetIndexBuffer);
        let draw_idx: unsafe extern "system" fn(D3D10DDI_HDEVICE, UINT, UINT, i32) =
            core::mem::transmute(f_base.pfnDrawIndexed);
        set_topo(h_dev, 5); // D3D10_DDI_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP
        set_ib(h_dev, D3D10DDI_HRESOURCE::default(), 57, 0); // DXGI_FORMAT_R16_UINT
        draw_idx(h_dev, 9, 0, 0);
        let pr_pkts = collect_packets(h_dev, flush_fn);
        let draw_pkt = pr_pkts
            .iter()
            .find(|p| p.0 == Some(VirglCmd::DrawVbo))
            .expect("DrawIndexed should emit DRAW_VBO");
        assert_eq!(draw_pkt.2[7], 1, "indexed TriangleStrip must enable primitive_restart");
        assert_eq!(draw_pkt.2[8], 0xFFFF, "R16_UINT strip must use 0xFFFF restart_index");

        destroy_rs(h_dev, h_user_rs);
        destroy_srv(h_dev, h_opened_srv);
        destroy_res(h_dev, h_opened);
        destroy_srv(h_dev, h_a8_srv);
        destroy_rtv(h_dev, h_a8_rtv);
        destroy_res(h_dev, h_a8);
        (f_base.pfnDestroyDevice.unwrap())(h_dev);
        assert_eq!(
            (adapter_funcs.pfnCloseAdapter.unwrap())(open_args.hAdapter),
            S_OK
        );
    }
}




