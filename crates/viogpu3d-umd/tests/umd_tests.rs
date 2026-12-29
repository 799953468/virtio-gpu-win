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
fn test_d3d9_returns_notimpl_and_live_d3d11_falls_back_safely_for_dwm_rdp() {
    assert_eq!(unsafe { OpenAdapter(core::ptr::null_mut()) }, E_NOTIMPL);

    let dummy_cbs: D3DDDI_ADAPTERCALLBACKS = unsafe { core::mem::zeroed() };
    let mut adapter_funcs: D3D10_2DDI_ADAPTERFUNCS = unsafe { core::mem::zeroed() };
    let mut open_args = D3D10DDIARG_OPENADAPTER {
        hRTAdapter: D3D10DDI_HRTADAPTER::default(),
        hAdapter: D3D10DDI_HADAPTER::default(),
        Interface: D3D11_0_DDI_INTERFACE_VERSION,
        Version: 4,
        pAdapterCallbacks: &dummy_cbs,
        pAdapterFuncs_2: &mut adapter_funcs,
    };
    assert_eq!(unsafe { OpenAdapter10_2(&mut open_args) }, DXGI_ERROR_UNSUPPORTED);
}
