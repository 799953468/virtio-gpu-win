//! VirtIO-GPU 2D formats, Gallium3D/VirGL pipe formats & state enums, and DXGI format mapping.

/// VirtIO-GPU 2D scanout formats (`enum virtio_gpu_formats`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioGpuFormat {
    B8G8R8A8Unorm = 1,
    B8G8R8X8Unorm = 2,
    A8R8G8B8Unorm = 3,
    X8R8G8B8Unorm = 4,
    R8G8B8A8Unorm = 67,
    X8B8G8R8Unorm = 68,
    A8B8G8R8Unorm = 121,
    R8G8B8X8Unorm = 134,
}

/// Gallium3D `pipe_format` values (matching Mesa `virgl_hw.h` / `p_format.h`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeFormat {
    None = 0,
    B8G8R8A8Unorm = 1,
    B8G8R8X8Unorm = 2,
    A8R8G8B8Unorm = 3,
    X8R8G8B8Unorm = 4,
    B5G5R5A1Unorm = 5,
    B4G4R4A4Unorm = 6,
    B5G6R5Unorm = 7,
    R10G10B10A2Unorm = 8,
    L8Unorm = 9,
    A8Unorm = 10,
    I8Unorm = 11,
    L8A8Unorm = 12,
    L16Unorm = 13,
    Z16Unorm = 16,
    Z32Unorm = 17,
    Z32Float = 18,
    Z24UnormS8Uint = 19,
    S8UintZ24Unorm = 20,
    Z24X8Unorm = 21,
    R32Float = 28,
    R32G32Float = 29,
    R32G32B32Float = 30,
    R32G32B32A32Float = 31,
    R16Unorm = 48,
    R16G16Unorm = 49,
    R16G16B16A16Unorm = 51,
    R16Snorm = 56,
    R16G16Snorm = 57,
    R16G16B16A16Snorm = 59,
    R16Float = 91,
    R16G16Float = 92,
    R16G16B16Float = 93,
    R16G16B16A16Float = 94,
    R8Unorm = 64,
    R8G8Unorm = 65,
    R8G8B8Unorm = 66,
    R8G8B8A8Unorm = 67,
    R8Snorm = 74,
    R8G8Snorm = 75,
    R8G8B8A8Snorm = 77,
    R8G8B8X8Unorm = 134,
    R8G8B8A8Srgb = 104,
    B8G8R8A8Srgb = 100,
    B8G8R8X8Srgb = 101,
    Dxt1Rgb = 105,
    Dxt1Rgba = 106,
    Dxt3Rgba = 107,
    Dxt5Rgba = 108,
    R32Uint = 193,
    R32G32Uint = 194,
    R32G32B32Uint = 195,
    R32G32B32A32Uint = 196,
    R32Sint = 197,
    R32G32Sint = 198,
    R32G32B32Sint = 199,
    R32G32B32A32Sint = 200,
    R16Uint = 185,
    R16G16Uint = 186,
    R16G16B16A16Uint = 188,
    R16Sint = 189,
    R16G16Sint = 190,
    R16G16B16A16Sint = 192,
    R8Uint = 177,
    R8G8Uint = 178,
    R8G8B8A8Uint = 180,
    R8Sint = 181,
    R8G8Sint = 182,
    R8G8B8A8Sint = 184,
    Z32FloatS8X24Uint = 126,
    R11G11B10Float = 124,
    R10G10B10A2Uint = 253,
    BptcRgbaUnorm = 255,
    BptcSrgba = 256,
}

impl PipeFormat {
    /// Returns `true` for 4x4 block-compressed texture formats (`BC1`/`BC2`/`BC3`/`BC7`).
    pub const fn is_block_compressed(self) -> bool {
        matches!(
            self,
            Self::Dxt1Rgb
                | Self::Dxt1Rgba
                | Self::Dxt3Rgba
                | Self::Dxt5Rgba
                | Self::BptcRgbaUnorm
                | Self::BptcSrgba
        )
    }

    /// Bytes per pixel (or per 4x4 block for block-compressed formats).
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::None => 0,
            Self::L8Unorm
            | Self::A8Unorm
            | Self::I8Unorm
            | Self::R8Unorm
            | Self::R8Snorm
            | Self::R8Uint
            | Self::R8Sint => 1,
            Self::B5G5R5A1Unorm
            | Self::B4G4R4A4Unorm
            | Self::B5G6R5Unorm
            | Self::L8A8Unorm
            | Self::L16Unorm
            | Self::Z16Unorm
            | Self::R16Unorm
            | Self::R16Snorm
            | Self::R16Float
            | Self::R8G8Unorm
            | Self::R8G8Snorm
            | Self::R16Uint
            | Self::R16Sint
            | Self::R8G8Uint
            | Self::R8G8Sint => 2,
            Self::R8G8B8Unorm => 3,
            Self::B8G8R8A8Unorm
            | Self::B8G8R8X8Unorm
            | Self::A8R8G8B8Unorm
            | Self::X8R8G8B8Unorm
            | Self::R10G10B10A2Unorm
            | Self::R10G10B10A2Uint
            | Self::Z32Unorm
            | Self::Z32Float
            | Self::Z24UnormS8Uint
            | Self::S8UintZ24Unorm
            | Self::Z24X8Unorm
            | Self::R32Float
            | Self::R16G16Unorm
            | Self::R16G16Snorm
            | Self::R16G16Float
            | Self::R8G8B8A8Unorm
            | Self::R8G8B8A8Snorm
            | Self::R8G8B8X8Unorm
            | Self::R8G8B8A8Srgb
            | Self::B8G8R8A8Srgb
            | Self::B8G8R8X8Srgb
            | Self::R32Uint
            | Self::R32Sint
            | Self::R16G16Uint
            | Self::R16G16Sint
            | Self::R8G8B8A8Uint
            | Self::R8G8B8A8Sint
            | Self::R11G11B10Float => 4,
            Self::R16G16B16Float => 6,
            Self::R32G32Float
            | Self::R16G16B16A16Unorm
            | Self::R16G16B16A16Snorm
            | Self::R16G16B16A16Float
            | Self::R32G32Uint
            | Self::R32G32Sint
            | Self::R16G16B16A16Uint
            | Self::R16G16B16A16Sint
            | Self::Z32FloatS8X24Uint
            | Self::Dxt1Rgb
            | Self::Dxt1Rgba => 8,
            Self::R32G32B32Float | Self::R32G32B32Uint | Self::R32G32B32Sint => 12,
            Self::R32G32B32A32Float
            | Self::R32G32B32A32Uint
            | Self::R32G32B32A32Sint
            | Self::Dxt3Rgba
            | Self::Dxt5Rgba
            | Self::BptcRgbaUnorm
            | Self::BptcSrgba => 16,
        }
    }

    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::None),
            1 => Some(Self::B8G8R8A8Unorm),
            2 => Some(Self::B8G8R8X8Unorm),
            3 => Some(Self::A8R8G8B8Unorm),
            4 => Some(Self::X8R8G8B8Unorm),
            5 => Some(Self::B5G5R5A1Unorm),
            6 => Some(Self::B4G4R4A4Unorm),
            7 => Some(Self::B5G6R5Unorm),
            8 => Some(Self::R10G10B10A2Unorm),
            10 => Some(Self::A8Unorm),
            16 => Some(Self::Z16Unorm),
            18 => Some(Self::Z32Float),
            19 => Some(Self::Z24UnormS8Uint),
            20 => Some(Self::S8UintZ24Unorm),
            28 => Some(Self::R32Float),
            29 => Some(Self::R32G32Float),
            30 => Some(Self::R32G32B32Float),
            31 => Some(Self::R32G32B32A32Float),
            48 => Some(Self::R16Unorm),
            49 => Some(Self::R16G16Unorm),
            51 => Some(Self::R16G16B16A16Unorm),
            56 => Some(Self::R16Snorm),
            57 => Some(Self::R16G16Snorm),
            59 => Some(Self::R16G16B16A16Snorm),
            64 => Some(Self::R8Unorm),
            65 => Some(Self::R8G8Unorm),
            66 => Some(Self::R8G8B8Unorm),
            67 => Some(Self::R8G8B8A8Unorm),
            74 => Some(Self::R8Snorm),
            75 => Some(Self::R8G8Snorm),
            77 => Some(Self::R8G8B8A8Snorm),
            91 => Some(Self::R16Float),
            92 => Some(Self::R16G16Float),
            94 => Some(Self::R16G16B16A16Float),
            100 => Some(Self::B8G8R8A8Srgb),
            101 => Some(Self::B8G8R8X8Srgb),
            104 => Some(Self::R8G8B8A8Srgb),
            105 => Some(Self::Dxt1Rgb),
            106 => Some(Self::Dxt1Rgba),
            107 => Some(Self::Dxt3Rgba),
            108 => Some(Self::Dxt5Rgba),
            124 => Some(Self::R11G11B10Float),
            126 => Some(Self::Z32FloatS8X24Uint),
            134 => Some(Self::R8G8B8X8Unorm),
            177 => Some(Self::R8Uint),
            178 => Some(Self::R8G8Uint),
            180 => Some(Self::R8G8B8A8Uint),
            181 => Some(Self::R8Sint),
            182 => Some(Self::R8G8Sint),
            184 => Some(Self::R8G8B8A8Sint),
            185 => Some(Self::R16Uint),
            186 => Some(Self::R16G16Uint),
            188 => Some(Self::R16G16B16A16Uint),
            189 => Some(Self::R16Sint),
            190 => Some(Self::R16G16Sint),
            192 => Some(Self::R16G16B16A16Sint),
            193 => Some(Self::R32Uint),
            194 => Some(Self::R32G32Uint),
            195 => Some(Self::R32G32B32Uint),
            196 => Some(Self::R32G32B32A32Uint),
            197 => Some(Self::R32Sint),
            198 => Some(Self::R32G32Sint),
            199 => Some(Self::R32G32B32Sint),
            200 => Some(Self::R32G32B32A32Sint),
            253 => Some(Self::R10G10B10A2Uint),
            255 => Some(Self::BptcRgbaUnorm),
            256 => Some(Self::BptcSrgba),
            _ => None,
        }
    }

    pub const fn to_dxgi_format(self) -> DxgiFormat {
        match self {
            Self::B8G8R8A8Unorm => DxgiFormat::B8G8R8A8Unorm,
            Self::B8G8R8X8Unorm => DxgiFormat::B8G8R8X8Unorm,
            Self::B8G8R8A8Srgb => DxgiFormat::B8G8R8A8UnormSrgb,
            Self::B8G8R8X8Srgb => DxgiFormat::B8G8R8X8UnormSrgb,
            Self::R8G8B8A8Unorm => DxgiFormat::R8G8B8A8Unorm,
            Self::R8G8B8A8Srgb => DxgiFormat::R8G8B8A8UnormSrgb,
            Self::R8G8B8A8Uint => DxgiFormat::R8G8B8A8Uint,
            Self::R8G8B8A8Snorm => DxgiFormat::R8G8B8A8Snorm,
            Self::R8G8B8A8Sint => DxgiFormat::R8G8B8A8Sint,
            Self::R16G16B16A16Float => DxgiFormat::R16G16B16A16Float,
            Self::R16G16B16A16Unorm => DxgiFormat::R16G16B16A16Unorm,
            Self::R16G16B16A16Uint => DxgiFormat::R16G16B16A16Uint,
            Self::R16G16B16A16Snorm => DxgiFormat::R16G16B16A16Snorm,
            Self::R16G16B16A16Sint => DxgiFormat::R16G16B16A16Sint,
            Self::R32G32B32A32Float => DxgiFormat::R32G32B32A32Float,
            Self::R32G32B32A32Uint => DxgiFormat::R32G32B32A32Uint,
            Self::R32G32B32A32Sint => DxgiFormat::R32G32B32A32Sint,
            Self::R32G32B32Float => DxgiFormat::R32G32B32Float,
            Self::R32G32B32Uint => DxgiFormat::R32G32B32Uint,
            Self::R32G32B32Sint => DxgiFormat::R32G32B32Sint,
            Self::R32G32Float => DxgiFormat::R32G32Float,
            Self::R32G32Uint => DxgiFormat::R32G32Uint,
            Self::R32G32Sint => DxgiFormat::R32G32Sint,
            Self::R32Float => DxgiFormat::R32Float,
            Self::R32Uint => DxgiFormat::R32Uint,
            Self::R32Sint => DxgiFormat::R32Sint,
            Self::R16G16Float => DxgiFormat::R16G16Float,
            Self::R16G16Unorm => DxgiFormat::R16G16Unorm,
            Self::R16G16Uint => DxgiFormat::R16G16Uint,
            Self::R16G16Snorm => DxgiFormat::R16G16Snorm,
            Self::R16G16Sint => DxgiFormat::R16G16Sint,
            Self::R16Float => DxgiFormat::R16Float,
            Self::R16Unorm => DxgiFormat::R16Unorm,
            Self::R16Uint => DxgiFormat::R16Uint,
            Self::R16Snorm => DxgiFormat::R16Snorm,
            Self::R16Sint => DxgiFormat::R16Sint,
            Self::R8G8Unorm => DxgiFormat::R8G8Unorm,
            Self::R8G8Uint => DxgiFormat::R8G8Uint,
            Self::R8G8Snorm => DxgiFormat::R8G8Snorm,
            Self::R8G8Sint => DxgiFormat::R8G8Sint,
            Self::R8Unorm => DxgiFormat::R8Unorm,
            Self::R8Uint => DxgiFormat::R8Uint,
            Self::R8Snorm => DxgiFormat::R8Snorm,
            Self::R8Sint => DxgiFormat::R8Sint,
            Self::A8Unorm => DxgiFormat::A8Unorm,
            Self::R10G10B10A2Unorm => DxgiFormat::R10G10B10A2Unorm,
            Self::R10G10B10A2Uint => DxgiFormat::R10G10B10A2Uint,
            Self::R11G11B10Float => DxgiFormat::R11G11B10Float,
            Self::B5G6R5Unorm => DxgiFormat::B5G6R5Unorm,
            Self::B5G5R5A1Unorm => DxgiFormat::B5G5R5A1Unorm,
            Self::B4G4R4A4Unorm => DxgiFormat::B4G4R4A4Unorm,
            Self::Z16Unorm => DxgiFormat::D16Unorm,
            Self::Z32Float => DxgiFormat::D32Float,
            Self::Z24UnormS8Uint | Self::S8UintZ24Unorm => DxgiFormat::D24UnormS8Uint,
            Self::Z32FloatS8X24Uint => DxgiFormat::D32FloatS8X24Uint,
            Self::Dxt1Rgb | Self::Dxt1Rgba => DxgiFormat::Bc1Unorm,
            Self::Dxt3Rgba => DxgiFormat::Bc2Unorm,
            Self::Dxt5Rgba => DxgiFormat::Bc3Unorm,
            Self::BptcRgbaUnorm => DxgiFormat::Bc7Unorm,
            Self::BptcSrgba => DxgiFormat::Bc7UnormSrgb,
            _ => DxgiFormat::B8G8R8A8Unorm,
        }
    }
}

/// Subset of Windows `DXGI_FORMAT` values used across WDDM KMD and D3D11 UMD.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DxgiFormat {
    Unknown = 0,
    R32G32B32A32Float = 2,
    R32G32B32A32Uint = 3,
    R32G32B32A32Sint = 4,
    R32G32B32Float = 6,
    R32G32B32Uint = 7,
    R32G32B32Sint = 8,
    R16G16B16A16Float = 10,
    R16G16B16A16Unorm = 11,
    R16G16B16A16Uint = 12,
    R16G16B16A16Snorm = 13,
    R16G16B16A16Sint = 14,
    R32G32Float = 16,
    R32G32Uint = 17,
    R32G32Sint = 18,
    D32FloatS8X24Uint = 20,
    R10G10B10A2Unorm = 24,
    R10G10B10A2Uint = 25,
    R11G11B10Float = 26,
    R8G8B8A8Unorm = 28,
    R8G8B8A8UnormSrgb = 29,
    R8G8B8A8Uint = 30,
    R8G8B8A8Snorm = 31,
    R8G8B8A8Sint = 32,
    R16G16Float = 34,
    R16G16Unorm = 35,
    R16G16Uint = 36,
    R16G16Snorm = 37,
    R16G16Sint = 38,
    D32Float = 40,
    R32Float = 41,
    R32Uint = 42,
    R32Sint = 43,
    D24UnormS8Uint = 45,
    R8G8Unorm = 49,
    R8G8Uint = 50,
    R8G8Snorm = 51,
    R8G8Sint = 52,
    R16Float = 54,
    D16Unorm = 55,
    R16Unorm = 56,
    R16Uint = 57,
    R16Snorm = 58,
    R16Sint = 59,
    R8Unorm = 61,
    R8Uint = 62,
    R8Snorm = 63,
    R8Sint = 64,
    A8Unorm = 65,
    Bc1Unorm = 71,
    Bc2Unorm = 74,
    Bc3Unorm = 77,
    B5G6R5Unorm = 85,
    B5G5R5A1Unorm = 86,
    B8G8R8A8Unorm = 87,
    B8G8R8X8Unorm = 88,
    B8G8R8A8UnormSrgb = 91,
    B8G8R8X8UnormSrgb = 93,
    Bc7Unorm = 98,
    Bc7UnormSrgb = 99,
    B4G4R4A4Unorm = 115,
}

impl DxgiFormat {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 | 2 => Self::R32G32B32A32Float, // 1 = R32G32B32A32_TYPELESS
            3 => Self::R32G32B32A32Uint,
            4 => Self::R32G32B32A32Sint,
            5 | 6 => Self::R32G32B32Float, // 5 = R32G32B32_TYPELESS
            7 => Self::R32G32B32Uint,
            8 => Self::R32G32B32Sint,
            9 | 10 => Self::R16G16B16A16Float, // 9 = R16G16B16A16_TYPELESS
            11 => Self::R16G16B16A16Unorm,
            12 => Self::R16G16B16A16Uint,
            13 => Self::R16G16B16A16Snorm,
            14 => Self::R16G16B16A16Sint,
            15 | 16 => Self::R32G32Float, // 15 = R32G32_TYPELESS
            17 => Self::R32G32Uint,
            18 => Self::R32G32Sint,
            19 | 20 | 21 | 22 => Self::D32FloatS8X24Uint, // 19 = R32G8X24_TYPELESS, 21/22 = depth/stencil views
            23 | 24 => Self::R10G10B10A2Unorm, // 23 = R10G10B10A2_TYPELESS
            25 => Self::R10G10B10A2Uint,
            26 => Self::R11G11B10Float,
            27 | 28 => Self::R8G8B8A8Unorm, // 27 = R8G8B8A8_TYPELESS
            29 => Self::R8G8B8A8UnormSrgb,
            30 => Self::R8G8B8A8Uint,
            31 => Self::R8G8B8A8Snorm,
            32 => Self::R8G8B8A8Sint,
            33 | 34 => Self::R16G16Float, // 33 = R16G16_TYPELESS
            35 => Self::R16G16Unorm,
            36 => Self::R16G16Uint,
            37 => Self::R16G16Snorm,
            38 => Self::R16G16Sint,
            39 | 41 => Self::R32Float, // 39 = R32_TYPELESS
            40 => Self::D32Float,
            42 => Self::R32Uint,
            43 => Self::R32Sint,
            44 | 45 | 46 | 47 => Self::D24UnormS8Uint, // 44 = R24G8_TYPELESS, 46/47 = depth/stencil views
            48 | 49 => Self::R8G8Unorm, // 48 = R8G8_TYPELESS
            50 => Self::R8G8Uint,
            51 => Self::R8G8Snorm,
            52 => Self::R8G8Sint,
            53 | 54 => Self::R16Float, // 53 = R16_TYPELESS
            55 => Self::D16Unorm,
            56 => Self::R16Unorm,
            57 => Self::R16Uint,
            58 => Self::R16Snorm,
            59 => Self::R16Sint,
            60 | 61 => Self::R8Unorm, // 60 = R8_TYPELESS
            62 => Self::R8Uint,
            63 => Self::R8Snorm,
            64 => Self::R8Sint,
            65 => Self::A8Unorm,
            70 | 71 | 72 => Self::Bc1Unorm, // BC1_TYPELESS / UNORM / UNORM_SRGB
            73 | 74 | 75 => Self::Bc2Unorm,
            76 | 77 | 78 => Self::Bc3Unorm,
            85 => Self::B5G6R5Unorm,
            86 => Self::B5G5R5A1Unorm,
            87 | 90 => Self::B8G8R8A8Unorm, // 90 = B8G8R8A8_TYPELESS
            88 | 92 => Self::B8G8R8X8Unorm, // 92 = B8G8R8X8_TYPELESS
            91 => Self::B8G8R8A8UnormSrgb,
            93 => Self::B8G8R8X8UnormSrgb,
            97 | 98 => Self::Bc7Unorm, // 97 = BC7_TYPELESS
            99 => Self::Bc7UnormSrgb,
            115 => Self::B4G4R4A4Unorm,
            _ => Self::Unknown,
        }
    }

    pub const fn to_pipe_format(self) -> PipeFormat {
        match self {
            Self::Unknown => PipeFormat::None,
            Self::R32G32B32A32Float => PipeFormat::R32G32B32A32Float,
            Self::R32G32B32A32Uint => PipeFormat::R32G32B32A32Uint,
            Self::R32G32B32A32Sint => PipeFormat::R32G32B32A32Sint,
            Self::R32G32B32Float => PipeFormat::R32G32B32Float,
            Self::R32G32B32Uint => PipeFormat::R32G32B32Uint,
            Self::R32G32B32Sint => PipeFormat::R32G32B32Sint,
            Self::R16G16B16A16Float => PipeFormat::R16G16B16A16Float,
            Self::R16G16B16A16Unorm => PipeFormat::R16G16B16A16Unorm,
            Self::R16G16B16A16Uint => PipeFormat::R16G16B16A16Uint,
            Self::R16G16B16A16Snorm => PipeFormat::R16G16B16A16Snorm,
            Self::R16G16B16A16Sint => PipeFormat::R16G16B16A16Sint,
            Self::R32G32Float => PipeFormat::R32G32Float,
            Self::R32G32Uint => PipeFormat::R32G32Uint,
            Self::R32G32Sint => PipeFormat::R32G32Sint,
            Self::D32FloatS8X24Uint => PipeFormat::Z32FloatS8X24Uint,
            Self::R10G10B10A2Unorm => PipeFormat::R10G10B10A2Unorm,
            Self::R10G10B10A2Uint => PipeFormat::R10G10B10A2Uint,
            Self::R11G11B10Float => PipeFormat::R11G11B10Float,
            Self::R8G8B8A8Unorm => PipeFormat::R8G8B8A8Unorm,
            Self::R8G8B8A8UnormSrgb => PipeFormat::R8G8B8A8Srgb,
            Self::R8G8B8A8Uint => PipeFormat::R8G8B8A8Uint,
            Self::R8G8B8A8Snorm => PipeFormat::R8G8B8A8Snorm,
            Self::R8G8B8A8Sint => PipeFormat::R8G8B8A8Sint,
            Self::R16G16Float => PipeFormat::R16G16Float,
            Self::R16G16Unorm => PipeFormat::R16G16Unorm,
            Self::R16G16Uint => PipeFormat::R16G16Uint,
            Self::R16G16Snorm => PipeFormat::R16G16Snorm,
            Self::R16G16Sint => PipeFormat::R16G16Sint,
            Self::D32Float => PipeFormat::Z32Float,
            Self::R32Float => PipeFormat::R32Float,
            Self::R32Uint => PipeFormat::R32Uint,
            Self::R32Sint => PipeFormat::R32Sint,
            // OpenGL `GL_DEPTH24_STENCIL8` is registered in virglrenderer's `tex_conv_table`
            // exclusively under `VIRGL_FORMAT_S8_UINT_Z24_UNORM` (20); `Z24_UNORM_S8_UINT` (19)
            // has `internalformat == 0` and fails resource creation with `Unknown format is 19`.
            Self::D24UnormS8Uint => PipeFormat::S8UintZ24Unorm,
            Self::R8G8Unorm => PipeFormat::R8G8Unorm,
            Self::R8G8Uint => PipeFormat::R8G8Uint,
            Self::R8G8Snorm => PipeFormat::R8G8Snorm,
            Self::R8G8Sint => PipeFormat::R8G8Sint,
            Self::R16Float => PipeFormat::R16Float,
            Self::D16Unorm => PipeFormat::Z16Unorm,
            Self::R16Unorm => PipeFormat::R16Unorm,
            Self::R16Uint => PipeFormat::R16Uint,
            Self::R16Snorm => PipeFormat::R16Snorm,
            Self::R16Sint => PipeFormat::R16Sint,
            Self::R8Unorm => PipeFormat::R8Unorm,
            Self::R8Uint => PipeFormat::R8Uint,
            Self::R8Snorm => PipeFormat::R8Snorm,
            Self::R8Sint => PipeFormat::R8Sint,
            Self::A8Unorm => PipeFormat::A8Unorm,
            Self::Bc1Unorm => PipeFormat::Dxt1Rgba,
            Self::Bc2Unorm => PipeFormat::Dxt3Rgba,
            Self::Bc3Unorm => PipeFormat::Dxt5Rgba,
            Self::B5G6R5Unorm => PipeFormat::B5G6R5Unorm,
            Self::B5G5R5A1Unorm => PipeFormat::B5G5R5A1Unorm,
            Self::B8G8R8A8Unorm => PipeFormat::B8G8R8A8Unorm,
            Self::B8G8R8X8Unorm => PipeFormat::B8G8R8X8Unorm,
            Self::B8G8R8A8UnormSrgb => PipeFormat::B8G8R8A8Srgb,
            Self::B8G8R8X8UnormSrgb => PipeFormat::B8G8R8X8Srgb,
            Self::Bc7Unorm => PipeFormat::BptcRgbaUnorm,
            Self::Bc7UnormSrgb => PipeFormat::BptcSrgba,
            Self::B4G4R4A4Unorm => PipeFormat::B4G4R4A4Unorm,
        }
    }
}

/// Exact CPU memory layout for any Windows `DXGI_FORMAT` (`0..=132`).
///
/// Using this table instead of falling back to 4 bpp BGRA8 prevents buffer over-reads
/// (`0xC0000005` in `memcpy`) when DirectWrite, D2D, LogonUI, or Media Foundation pass
/// formats such as `R1_UNORM (66)`, `R16_UNORM (56)`, `BC4/BC5/BC6H`, or `NV12/P010`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DxgiSurfaceLayout {
    pub row_pitch: u32,
    pub num_rows: u32,
    pub block_width: u32,
    pub block_height: u32,
    pub block_bytes: u32,
    pub is_planar_yuv: bool,
}

impl DxgiSurfaceLayout {
    /// Total byte size of one 2D slice (`row_pitch * num_rows`).
    pub const fn slice_bytes(self) -> u32 {
        self.row_pitch.saturating_mul(self.num_rows)
    }
}

/// Computes the exact CPU memory layout for all official Windows `DXGI_FORMAT` values (`0..=132`).
pub const fn dxgi_format_surface_layout(
    dxgi_fmt: u32,
    width: u32,
    height: u32,
) -> DxgiSurfaceLayout {
    let w = if width == 0 { 1 } else { width };
    let h = if height == 0 { 1 } else { height };

    match dxgi_fmt {
        // 128-bit (16 B/pixel): R32G32B32A32_*
        1..=4 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(16),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 16,
            is_planar_yuv: false,
        },
        // 96-bit (12 B/pixel): R32G32B32_*
        5..=8 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(12),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 12,
            is_planar_yuv: false,
        },
        // 64-bit (8 B/pixel): R16G16B16A16_*, R32G32_*, R32G8X24_* / D32S8X24, Y416 (102)
        9..=22 | 102 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(8),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 8,
            is_planar_yuv: false,
        },
        // 32-bit (4 B/pixel): R10G10B10A2_*, R11G11B10F, R8G8B8A8_*, R16G16_*, R32_*, R24G8_*,
        // R9G9B9E5 (67), B8G8R8A8/X8_* (87..=93), AYUV (100), Y410 (101)
        23..=47 | 67 | 87..=93 | 100 | 101 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(4),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 4,
            is_planar_yuv: false,
        },
        // 16-bit (2 B/pixel): R8G8_*, R16_* / D16, B5G6R5 (85), B5G5R5A1 (86), A8P8 (114), B4G4R4A4 (115)
        48..=59 | 85 | 86 | 114 | 115 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(2),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 2,
            is_planar_yuv: false,
        },
        // 8-bit (1 B/pixel): R8_*, A8_UNORM (65), AI44 (110), IA44 (112), P8 (113)
        60..=65 | 110 | 112 | 113 => DxgiSurfaceLayout {
            row_pitch: w,
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 1,
            is_planar_yuv: false,
        },
        // 1-bit monochrome (R1_UNORM = 66): 8 horizontal texels per byte (DirectWrite/LogonUI)
        66 => DxgiSurfaceLayout {
            row_pitch: w.div_ceil(8),
            num_rows: h,
            block_width: 8,
            block_height: 1,
            block_bytes: 1,
            is_planar_yuv: false,
        },
        // 2x1 packed 32-bit/pair: R8G8_B8G8 (68), G8R8_G8B8 (69), YUY2 (107)
        68 | 69 | 107 => DxgiSurfaceLayout {
            row_pitch: w.div_ceil(2).saturating_mul(4),
            num_rows: h,
            block_width: 2,
            block_height: 1,
            block_bytes: 4,
            is_planar_yuv: false,
        },
        // 2x1 packed 64-bit/pair: Y210 (108), Y216 (109)
        108 | 109 => DxgiSurfaceLayout {
            row_pitch: w.div_ceil(2).saturating_mul(8),
            num_rows: h,
            block_width: 2,
            block_height: 1,
            block_bytes: 8,
            is_planar_yuv: false,
        },
        // 4x4 block-compressed 8 B/block: BC1 (70..=72), BC4 (79..=81)
        70..=72 | 79..=81 => DxgiSurfaceLayout {
            row_pitch: w.div_ceil(4).saturating_mul(8),
            num_rows: h.div_ceil(4),
            block_width: 4,
            block_height: 4,
            block_bytes: 8,
            is_planar_yuv: false,
        },
        // 4x4 block-compressed 16 B/block: BC2 (73..=75), BC3 (76..=78), BC5 (82..=84), BC6H (94..=96), BC7 (97..=99)
        73..=78 | 82..=84 | 94..=99 => DxgiSurfaceLayout {
            row_pitch: w.div_ceil(4).saturating_mul(16),
            num_rows: h.div_ceil(4),
            block_width: 4,
            block_height: 4,
            block_bytes: 16,
            is_planar_yuv: false,
        },
        // Planar 4:2:0 8-bit: NV12 (103), 420_OPAQUE (106), NV11 (111)
        103 | 106 | 111 => DxgiSurfaceLayout {
            row_pitch: w,
            num_rows: h.saturating_add(h.div_ceil(2)),
            block_width: 1,
            block_height: 1,
            block_bytes: 1,
            is_planar_yuv: true,
        },
        // Planar 4:2:0 16-bit: P010 (104), P016 (105)
        104 | 105 => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(2),
            num_rows: h.saturating_add(h.div_ceil(2)),
            block_width: 1,
            block_height: 1,
            block_bytes: 2,
            is_planar_yuv: true,
        },
        // Planar 4:2:2 8-bit: P208 (130), V208 (131)
        130 | 131 => DxgiSurfaceLayout {
            row_pitch: w,
            num_rows: h.saturating_mul(2),
            block_width: 1,
            block_height: 1,
            block_bytes: 1,
            is_planar_yuv: true,
        },
        // Planar 4:4:4 8-bit: V408 (132)
        132 => DxgiSurfaceLayout {
            row_pitch: w,
            num_rows: h.saturating_mul(3),
            block_width: 1,
            block_height: 1,
            block_bytes: 1,
            is_planar_yuv: true,
        },
        // UNKNOWN (0) or future formats: conservative 4 B/pixel fallback
        _ => DxgiSurfaceLayout {
            row_pitch: w.saturating_mul(4),
            num_rows: h,
            block_width: 1,
            block_height: 1,
            block_bytes: 4,
            is_planar_yuv: false,
        },
    }
}

/// Picks a VirGL `PipeFormat` with matching or wider byte-per-element width for raw DXGI formats
/// that have no direct `DxgiFormat` mapping (e.g. `R1_UNORM`, `R16_UNORM`, `NV12`).
pub const fn fallback_pipe_format_for_dxgi(dxgi_fmt: u32) -> PipeFormat {
    let layout = dxgi_format_surface_layout(dxgi_fmt, 4, 4);
    if layout.block_height == 4 {
        if layout.block_bytes == 8 {
            return PipeFormat::Dxt1Rgba;
        }
        return PipeFormat::Dxt5Rgba;
    }
    if layout.block_width == 2 {
        return match layout.block_bytes {
            4 => PipeFormat::R16Uint,
            8 => PipeFormat::R32Uint,
            _ => PipeFormat::B8G8R8A8Unorm,
        };
    }
    match layout.block_bytes {
        1 => PipeFormat::R8Unorm,
        2 => PipeFormat::R16Uint,
        4 => PipeFormat::B8G8R8A8Unorm,
        8 => PipeFormat::R16G16B16A16Float,
        12 => PipeFormat::R32G32B32Float,
        16 => PipeFormat::R32G32B32A32Float,
        _ => PipeFormat::B8G8R8A8Unorm,
    }
}

/// Gallium3D `pipe_texture_target`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeTextureTarget {
    Buffer = 0,
    Texture1d = 1,
    Texture2d = 2,
    Texture3d = 3,
    TextureCube = 4,
    TextureRect = 5,
    Texture1dArray = 6,
    Texture2dArray = 7,
    TextureCubeArray = 8,
}

impl PipeTextureTarget {
    pub const fn from_u32(val: u32) -> Self {
        match val {
            0 => Self::Buffer,
            1 => Self::Texture1d,
            2 => Self::Texture2d,
            3 => Self::Texture3d,
            4 => Self::TextureCube,
            5 => Self::TextureRect,
            6 => Self::Texture1dArray,
            7 => Self::Texture2dArray,
            8 => Self::TextureCubeArray,
            _ => Self::Texture2d,
        }
    }
}

/// Gallium3D / VirGL resource bind flags (`VIRGL_BIND_*` / `PIPE_BIND_*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PipeBindFlags(pub u32);

impl PipeBindFlags {
    pub const DEPTH_STENCIL: u32 = 1 << 0;
    pub const RENDER_TARGET: u32 = 1 << 1;
    pub const SAMPLER_VIEW: u32 = 1 << 3;
    pub const VERTEX_BUFFER: u32 = 1 << 4;
    pub const INDEX_BUFFER: u32 = 1 << 5;
    pub const CONSTANT_BUFFER: u32 = 1 << 6;
    pub const DISPLAY_TARGET: u32 = 1 << 7;
    pub const COMMAND_ARGS: u32 = 1 << 8;
    pub const STREAM_OUTPUT: u32 = 1 << 11;
    pub const SHADER_BUFFER: u32 = 1 << 14;
    pub const QUERY_BUFFER: u32 = 1 << 15;
    pub const CURSOR: u32 = 1 << 16;
    pub const CUSTOM: u32 = 1 << 17;
    pub const SCANOUT: u32 = 1 << 18;
    pub const STAGING: u32 = 1 << 19;
    pub const SHARED: u32 = 1 << 20;
    pub const LINEAR: u32 = 1 << 22;
}

/// Gallium3D `pipe_prim_type`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipePrimType {
    Points = 0,
    Lines = 1,
    LineLoop = 2,
    LineStrip = 3,
    Triangles = 4,
    TriangleStrip = 5,
    TriangleFan = 6,
    Quads = 7,
    QuadStrip = 8,
    Polygon = 9,
    LinesAdjacency = 10,
    LineStripAdjacency = 11,
    TrianglesAdjacency = 12,
    TriangleStripAdjacency = 13,
    Patches = 14,
}

/// Gallium3D `pipe_shader_type`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeShaderType {
    Vertex = 0,
    Fragment = 1,
    Geometry = 2,
    TessCtrl = 3,
    TessEval = 4,
    Compute = 5,
}

/// Gallium3D `PIPE_CLEAR_*` bitflags.
pub struct PipeClearFlags;
impl PipeClearFlags {
    pub const DEPTH: u32 = 1 << 0;
    pub const STENCIL: u32 = 1 << 1;
    pub const COLOR0: u32 = 1 << 2;
    pub const COLOR1: u32 = 1 << 3;
    pub const COLOR2: u32 = 1 << 4;
    pub const COLOR3: u32 = 1 << 5;
    pub const COLOR_ALL: u32 = 0xff << 2;
}

/// Gallium3D `pipe_compare_func`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeCompareFunc {
    Never = 0,
    Less = 1,
    Equal = 2,
    Lequal = 3,
    Greater = 4,
    Notequal = 5,
    Gequal = 6,
    Always = 7,
}

/// Gallium3D `pipe_blendfactor`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeBlendFactor {
    One = 1,
    SrcColor = 2,
    SrcAlpha = 3,
    DstAlpha = 4,
    DstColor = 5,
    SrcAlphaSaturate = 6,
    ConstColor = 7,
    ConstAlpha = 8,
    Src1Color = 9,
    Src1Alpha = 10,
    Zero = 0x11,
    InvSrcColor = 0x12,
    InvSrcAlpha = 0x13,
    InvDstAlpha = 0x14,
    InvDstColor = 0x15,
    InvConstColor = 0x17,
    InvConstAlpha = 0x18,
    InvSrc1Color = 0x19,
    InvSrc1Alpha = 0x1a,
}

/// Gallium3D `pipe_blend_func`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeBlendFunc {
    Add = 0,
    Subtract = 1,
    ReverseSubtract = 2,
    Min = 3,
    Max = 4,
}

/// Gallium3D `pipe_stencil_op`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeStencilOp {
    Keep = 0,
    Zero = 1,
    Replace = 2,
    Incr = 3,
    Decr = 4,
    IncrWrap = 5,
    DecrWrap = 6,
    Invert = 7,
}

/// Gallium3D `pipe_polygon_mode`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipePolygonMode {
    Fill = 0,
    Line = 1,
    Point = 2,
}

/// Gallium3D `PIPE_FACE_*`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeCullFace {
    None = 0,
    Front = 1,
    Back = 2,
    FrontAndBack = 3,
}

/// Gallium3D `PIPE_TEX_WRAP_*`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeTexWrap {
    Repeat = 0,
    Clamp = 1,
    ClampToEdge = 2,
    ClampToBorder = 3,
    MirrorRepeat = 4,
    MirrorClamp = 5,
    MirrorClampToEdge = 6,
    MirrorClampToBorder = 7,
}

/// Gallium3D `PIPE_TEX_FILTER_*`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeTexFilter {
    Nearest = 0,
    Linear = 1,
}

/// Gallium3D `PIPE_TEX_MIPFILTER_*`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeTexMipFilter {
    Nearest = 0,
    Linear = 1,
    None = 2,
}
