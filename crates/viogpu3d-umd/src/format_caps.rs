//! Shared WDDM 2.0 DXGI format capability & typeless-family MSAA consistency tables.
//!
//! Single source of truth used by both D3D11 (`OpenAdapter10_2`) and D3D12 (`OpenAdapter12`)
//! so `d3d11.dll!CDevice::Init` and `d3d12core.dll` format/MSAA invariants never diverge.

use virtio_gpu_proto::format::{DxgiFormat, PipeFormat};
use wddm_sys::nt::UINT;
use wddm_sys::umd::{
    D3D10_DDI_FORMAT_SUPPORT_BLENDABLE, D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_LOAD,
    D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET, D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET,
    D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE, D3D11_1DDI_FORMAT_SUPPORT_BUFFER,
    D3D11_1DDI_FORMAT_SUPPORT_DISPLAY, D3D11_1DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP,
    D3D11_1DDI_FORMAT_SUPPORT_SHADER_GATHER, D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES,
    D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER,
    D3DWDDM1_3DDI_CHECK_MULTISAMPLE_QUALITY_LEVELS_TILED_RESOURCE,
    D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS,
};

/// Returns `true` for raw `DXGI_FORMAT_*_TYPELESS` parent formats that cannot be bound directly
/// as views or render targets.
pub(crate) const fn raw_dxgi_format_is_typeless(format: u32) -> bool {
    matches!(
        format,
        1  // DXGI_FORMAT_R32G32B32A32_TYPELESS
        | 5  // DXGI_FORMAT_R32G32B32_TYPELESS
        | 9  // DXGI_FORMAT_R16G16B16A16_TYPELESS
        | 15 // DXGI_FORMAT_R32G32_TYPELESS
        | 19 // DXGI_FORMAT_R32G8X24_TYPELESS
        | 23 // DXGI_FORMAT_R10G10B10A2_TYPELESS
        | 27 // DXGI_FORMAT_R8G8B8A8_TYPELESS
        | 33 // DXGI_FORMAT_R16G16_TYPELESS
        | 39 // DXGI_FORMAT_R32_TYPELESS
        | 44 // DXGI_FORMAT_R24G8_TYPELESS
        | 48 // DXGI_FORMAT_R8G8_TYPELESS
        | 53 // DXGI_FORMAT_R16_TYPELESS
        | 60 // DXGI_FORMAT_R8_TYPELESS
        | 70 // DXGI_FORMAT_BC1_TYPELESS
        | 73 // DXGI_FORMAT_BC2_TYPELESS
        | 76 // DXGI_FORMAT_BC3_TYPELESS
        | 79 // DXGI_FORMAT_BC4_TYPELESS
        | 82 // DXGI_FORMAT_BC5_TYPELESS
        | 90 // DXGI_FORMAT_B8G8R8A8_TYPELESS
        | 92 // DXGI_FORMAT_B8G8R8X8_TYPELESS
        | 94 // DXGI_FORMAT_BC6H_TYPELESS
        | 97 // DXGI_FORMAT_BC7_TYPELESS
    )
}

/// Returns `true` for the uncompressed `DXGI_FORMAT_*_TYPELESS` parent formats whose concrete
/// render-target / depth-stencil children support MSAA.
///
/// Both `d3d11.dll!CDevice::Init` and `d3d12core.dll` enforce that
/// `CheckMultisampleQualityLevels(parent, s) == CheckMultisampleQualityLevels(child, s)`
/// for every MSAA-capable child of each typeless family (`0x887A0020` otherwise).
pub(crate) const fn raw_dxgi_format_is_msaa_typeless_parent(format: u32) -> bool {
    matches!(
        format,
        1  // R32G32B32A32_TYPELESS
        | 9  // R16G16B16A16_TYPELESS
        | 15 // R32G32_TYPELESS
        | 19 // R32G8X24_TYPELESS
        | 23 // R10G10B10A2_TYPELESS
        | 27 // R8G8B8A8_TYPELESS
        | 33 // R16G16_TYPELESS
        | 39 // R32_TYPELESS
        | 44 // R24G8_TYPELESS
        | 48 // R8G8_TYPELESS
        | 53 // R16_TYPELESS
        | 60 // R8_TYPELESS
        | 90 // B8G8R8A8_TYPELESS
        | 92 // B8G8R8X8_TYPELESS
    )
}

/// Returns `true` strictly for concrete typed `DXGI_FORMAT` values that Windows D3D11/D3D12
/// runtimes permit as MSAA render-target or depth-stencil targets.
pub(crate) const fn raw_dxgi_format_is_msaa_target(format: u32) -> bool {
    matches!(
        format,
        2 | 3 | 4                // R32G32B32A32_{FLOAT,UINT,SINT}
        | 10 | 11 | 12 | 13 | 14 // R16G16B16A16_{FLOAT,UNORM,UINT,SNORM,SINT}
        | 16 | 17 | 18           // R32G32_{FLOAT,UINT,SINT}
        | 20                     // D32_FLOAT_S8X24_UINT (NOT 21/22!)
        | 24 | 25                // R10G10B10A2_{UNORM,UINT} (NOT 89 XR_BIAS!)
        | 26                     // R11G11B10_FLOAT
        | 28 | 29 | 30 | 31 | 32 // R8G8B8A8_{UNORM,UNORM_SRGB,UINT,SNORM,SINT}
        | 34 | 35 | 36 | 37 | 38 // R16G16_{FLOAT,UNORM,UINT,SNORM,SINT}
        | 40 | 41 | 42 | 43      // D32_FLOAT, R32_{FLOAT,UINT,SINT}
        | 45                     // D24_UNORM_S8_UINT (NOT 46/47!)
        | 49 | 50 | 51 | 52      // R8G8_{UNORM,UINT,SNORM,SINT}
        | 54 | 55 | 56 | 57 | 58 | 59 // R16_FLOAT, D16_UNORM, R16_{UNORM,UINT,SNORM,SINT}
        | 61 | 62 | 63 | 64      // R8_{UNORM,UINT,SNORM,SINT}
        | 65                     // A8_UNORM
        | 85 | 86                // B5G6R5_UNORM, B5G5R5A1_UNORM
        | 87 | 88 | 91 | 93      // B8G8R8A8_{UNORM,UNORM_SRGB}, B8G8R8X8_{UNORM,UNORM_SRGB}
        | 115                    // B4G4R4A4_UNORM
    )
}

/// Shared WDDM 2.0 format support bitmask computation used by both D3D11 (`umd_check_format_support`)
/// and D3D12 (`d3d12_check_format_support`).
pub(crate) fn compute_format_support_caps(
    format: u32,
    is_11_1: bool,
    is_wddm2: bool,
    host_max_samples: u32,
) -> u32 {
    if raw_dxgi_format_is_typeless(format) {
        return 0;
    }
    let supports_msaa = host_max_samples >= 2;
    let msaa_rt = if supports_msaa && raw_dxgi_format_is_msaa_target(format) {
        D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET
    } else {
        0
    };
    let msaa_load = if supports_msaa {
        D3D10_DDI_FORMAT_SUPPORT_MULTISAMPLE_LOAD
    } else {
        0
    };

    // Depth/stencil SRV-only formats (`21, 22, 46, 47`) MUST NOT set `MULTISAMPLE_RENDERTARGET`.
    match format {
        21 | 46 => {
            return D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE | msaa_load;
        }
        22 | 47 => {
            return msaa_load;
        }
        20 | 40 | 45 | 55 => {
            return msaa_rt;
        }
        _ => {}
    }

    let dxgi_fmt = DxgiFormat::from_u32(format);
    let pipe_fmt = dxgi_fmt.to_pipe_format();
    if pipe_fmt == PipeFormat::None {
        return 0;
    }

    let msaa_color_caps = if msaa_rt != 0 {
        msaa_rt | msaa_load
    } else {
        0
    };
    let mut caps = 0u32;
    match dxgi_fmt {
        DxgiFormat::B8G8R8A8Unorm
        | DxgiFormat::B8G8R8X8Unorm
        | DxgiFormat::B8G8R8A8UnormSrgb
        | DxgiFormat::B8G8R8X8UnormSrgb
        | DxgiFormat::R8G8B8A8Unorm
        | DxgiFormat::R8G8B8A8UnormSrgb
        | DxgiFormat::R10G10B10A2Unorm
        | DxgiFormat::R16G16B16A16Float => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE
                | D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET
                | D3D10_DDI_FORMAT_SUPPORT_BLENDABLE
                | msaa_color_caps;
            if is_11_1 {
                caps |= D3D11_1DDI_FORMAT_SUPPORT_DISPLAY
                    | D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_SHADER_GATHER;
                if matches!(
                    dxgi_fmt,
                    DxgiFormat::B8G8R8A8Unorm
                        | DxgiFormat::B8G8R8X8Unorm
                        | DxgiFormat::R8G8B8A8Unorm
                        | DxgiFormat::R10G10B10A2Unorm
                ) {
                    caps |= D3D11_1DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP;
                }
                if matches!(
                    dxgi_fmt,
                    DxgiFormat::B8G8R8A8Unorm
                        | DxgiFormat::R8G8B8A8Unorm
                        | DxgiFormat::R10G10B10A2Unorm
                        | DxgiFormat::R16G16B16A16Float
                ) {
                    caps |= D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES;
                    if is_wddm2 {
                        caps |= D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS;
                    }
                }
            }
        }
        DxgiFormat::R32G32B32A32Float
        | DxgiFormat::R32G32Float
        | DxgiFormat::R32Float
        | DxgiFormat::R16G16B16A16Unorm
        | DxgiFormat::R16G16B16A16Snorm
        | DxgiFormat::R16G16Float
        | DxgiFormat::R16G16Unorm
        | DxgiFormat::R16G16Snorm
        | DxgiFormat::R16Float
        | DxgiFormat::R16Unorm
        | DxgiFormat::R16Snorm
        | DxgiFormat::R11G11B10Float
        | DxgiFormat::R8G8B8A8Snorm
        | DxgiFormat::R8G8Unorm
        | DxgiFormat::R8G8Snorm
        | DxgiFormat::R8Unorm
        | DxgiFormat::R8Snorm
        | DxgiFormat::A8Unorm
        | DxgiFormat::B5G6R5Unorm
        | DxgiFormat::B5G5R5A1Unorm
        | DxgiFormat::B4G4R4A4Unorm => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE
                | D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET
                | D3D10_DDI_FORMAT_SUPPORT_BLENDABLE
                | msaa_color_caps;
            if is_11_1 {
                caps |= D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_SHADER_GATHER;
                if matches!(
                    dxgi_fmt,
                    DxgiFormat::R16G16B16A16Unorm
                        | DxgiFormat::R16G16Unorm
                        | DxgiFormat::R16Unorm
                        | DxgiFormat::R8G8Unorm
                        | DxgiFormat::R8Unorm
                        | DxgiFormat::A8Unorm
                ) {
                    caps |= D3D11_1DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP;
                }
                if !matches!(
                    dxgi_fmt,
                    DxgiFormat::A8Unorm
                        | DxgiFormat::B5G6R5Unorm
                        | DxgiFormat::B5G5R5A1Unorm
                        | DxgiFormat::B4G4R4A4Unorm
                ) {
                    caps |= D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES;
                    if is_wddm2 {
                        caps |= D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS;
                    }
                }
            }
        }
        DxgiFormat::R32G32B32A32Uint
        | DxgiFormat::R32G32B32A32Sint
        | DxgiFormat::R16G16B16A16Uint
        | DxgiFormat::R16G16B16A16Sint
        | DxgiFormat::R32G32Uint
        | DxgiFormat::R32G32Sint
        | DxgiFormat::R10G10B10A2Uint
        | DxgiFormat::R8G8B8A8Uint
        | DxgiFormat::R8G8B8A8Sint
        | DxgiFormat::R16G16Uint
        | DxgiFormat::R16G16Sint
        | DxgiFormat::R32Uint
        | DxgiFormat::R32Sint
        | DxgiFormat::R8G8Uint
        | DxgiFormat::R8G8Sint
        | DxgiFormat::R16Uint
        | DxgiFormat::R16Sint
        | DxgiFormat::R8Uint
        | DxgiFormat::R8Sint => {
            caps = D3D10_DDI_FORMAT_SUPPORT_RENDERTARGET | msaa_color_caps;
            if is_11_1 {
                caps |= D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_BUFFER
                    | D3D11_1DDI_FORMAT_SUPPORT_UAV_WRITES
                    | D3D11_1DDI_FORMAT_SUPPORT_OUTPUT_MERGER_LOGIC_OP
                    | D3D11_1DDI_FORMAT_SUPPORT_SHADER_GATHER;
                if is_wddm2 {
                    caps |= D3DWDDM2_0DDI_FORMAT_SUPPORT_UAV_READS;
                }
            }
        }
        DxgiFormat::R32G32B32Uint | DxgiFormat::R32G32B32Sint => {
            caps = 0;
            if is_11_1 {
                caps |= D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER | D3D11_1DDI_FORMAT_SUPPORT_BUFFER;
            }
        }
        DxgiFormat::Bc1Unorm
        | DxgiFormat::Bc2Unorm
        | DxgiFormat::Bc3Unorm
        | DxgiFormat::Bc7Unorm
        | DxgiFormat::Bc7UnormSrgb => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE;
        }
        DxgiFormat::R32G32B32Float => {
            caps = D3D10_DDI_FORMAT_SUPPORT_SHADER_SAMPLE;
            if is_11_1 {
                caps |= D3D11_1DDI_FORMAT_SUPPORT_VERTEX_BUFFER | D3D11_1DDI_FORMAT_SUPPORT_BUFFER;
            }
        }
        _ => {}
    }
    caps
}

/// Shared MSAA quality level computation obeying Windows `d3d11.dll` & `d3d12core.dll`
/// typeless-family consistency rules.
pub(crate) fn compute_msaa_quality_levels(
    format: UINT,
    sample_count: UINT,
    flags: UINT,
    max_samples: u32,
) -> UINT {
    if (flags & D3DWDDM1_3DDI_CHECK_MULTISAMPLE_QUALITY_LEVELS_TILED_RESOURCE) != 0 {
        return 0;
    }
    if sample_count == 0 {
        return 0;
    }
    if sample_count == 1 {
        return 1;
    }
    if !sample_count.is_power_of_two() || sample_count > max_samples {
        return 0;
    }
    if raw_dxgi_format_is_msaa_target(format) || raw_dxgi_format_is_msaa_typeless_parent(format) {
        1
    } else {
        0
    }
}
