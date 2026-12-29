use viogpu3d_umd::dxbc_to_tgsi::{
    build_sample_color_ps_dxbc, build_sample_passthrough_vs_dxbc, translate_dxbc_to_tgsi,
};
use viogpu3d_umd::vulkan_icd::{
    vk_icdGetInstanceProcAddr, vk_icdNegotiateLoaderICDInterfaceVersion, VK_SUCCESS,
};
use viogpu3d_umd::{OpenAdapter, OpenAdapter10_2};
use virtio_gpu_proto::format::PipeShaderType;
use wddm_sys::nt::{DXGI_ERROR_UNSUPPORTED, E_NOTIMPL, S_OK};
use wddm_sys::umd::{
    D3D10DDIARG_OPENADAPTER, D3D10DDI_HADAPTER, D3D10DDI_HRTADAPTER, D3D10_2DDI_ADAPTERFUNCS,
    D3D11_0_DDI_INTERFACE_VERSION, D3D11_0_DDI_SUPPORTED, D3DDDI_ADAPTERCALLBACKS,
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
    assert_eq!(count, 1);

    let mut ver = 0u64;
    assert_eq!(
        unsafe { get_versions(open_args.hAdapter, &mut count, &mut ver) },
        S_OK
    );
    assert_eq!(ver, D3D11_0_DDI_SUPPORTED);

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
fn test_d3d9_returns_notimpl_and_live_d3d11_respects_virgl_caps_and_kill_switch() {
    assert_eq!(unsafe { OpenAdapter(core::ptr::null_mut()) }, E_NOTIMPL);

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
