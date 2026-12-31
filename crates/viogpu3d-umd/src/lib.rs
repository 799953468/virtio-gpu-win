#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

//! Windows WDDM User-Mode Display Driver (`viogpu3d_umd.dll`).
//!
//! Exports:
//! - `OpenAdapter10_2`: Direct3D 10.2 / 11.0 WDDM User-Mode Driver translating D3D11 calls
//!   and DXBC SM4/SM5 shaders into VirGL 3D command streams submitted to `viogpu3d.sys`.
//! - `OpenAdapter`: Direct3D 9 compatibility entry point.
//! - `vk_icdNegotiateLoaderICDInterfaceVersion`, `vk_icdGetInstanceProcAddr`,
//!   `vk_icdGetPhysicalDeviceProcAddr`: Venus-over-VirtIO Vulkan Installable Client Driver.

pub mod d3d11_umd;
pub mod d3d9_umd;
pub mod dx9_to_tgsi;
pub mod dxbc_to_tgsi;
pub mod transport;
pub mod vulkan_icd;

use wddm_sys::d3d9_umd::D3DDDIARG_OPENADAPTER;
use wddm_sys::nt::HRESULT;
use wddm_sys::umd::D3D10DDIARG_OPENADAPTER;

/// Official Windows WDDM D3D10.2 / D3D11 User-Mode Display Driver entry point.
#[no_mangle]
pub unsafe extern "system" fn OpenAdapter10_2(args: *mut D3D10DDIARG_OPENADAPTER) -> HRESULT {
    d3d11_umd::open_adapter_10_2(args)
}

/// Official Windows WDDM D3D9 / D3D9Ex User-Mode Display Driver entry point.
#[no_mangle]
pub unsafe extern "system" fn OpenAdapter(args: *mut D3DDDIARG_OPENADAPTER) -> HRESULT {
    d3d9_umd::open_adapter_d3d9(args)
}
