//! DirectX Bytecode (DXBC SM4/SM5) to Gallium3D TGSI Shader IR Translator.
//!
//! Parses binary DXBC containers (`DXBC` magic, `ISGN`/`OSGN`/`SHDR`/`SHEX` chunks) as well as
//! raw SM4/SM5 DWORD token streams passed by `d3d11.dll` (`pfnCreateVertexShader`, etc.),
//! decodes Shader Model 4.0/5.0 declarations, relative-indexed operands, immediate constant
//! buffers (`CUSTOMDATA`), multi-destination integer ops, and texture sampling, and emits
//! VirGL (`virglrenderer`) compliant TGSI text.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{Mutex, OnceLock};
use virtio_gpu_proto::format::PipeShaderType;

const SHADER_CACHE_MAX_ENTRIES: usize = 128;
const SHADER_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;

struct CachedShaderEntry {
    hash: u64,
    bytecode: Vec<u8>,
    sigs: Vec<(u32, u32)>,
    translated: TranslatedShader,
    approx_bytes: usize,
}

struct ShaderTranslationCache {
    entries: VecDeque<CachedShaderEntry>,
    total_bytes: usize,
}

impl ShaderTranslationCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(SHADER_CACHE_MAX_ENTRIES),
            total_bytes: 0,
        }
    }

    fn lookup(&self, hash: u64, bytecode: &[u8], sigs: &[(u32, u32)]) -> Option<TranslatedShader> {
        for entry in &self.entries {
            if entry.hash == hash
                && entry.bytecode.len() == bytecode.len()
                && entry.sigs.len() == sigs.len()
                && entry.sigs.as_slice() == sigs
                && entry.bytecode.as_slice() == bytecode
            {
                return Some(entry.translated.clone());
            }
        }
        None
    }

    fn insert(&mut self, hash: u64, bytecode: &[u8], sigs: &[(u32, u32)], translated: TranslatedShader) {
        let approx_bytes = bytecode
            .len()
            .saturating_add(translated.tgsi_text.len())
            .saturating_add(sigs.len() * 8)
            .saturating_add(translated.sampler_pairs.len() * 8);
        if approx_bytes > SHADER_CACHE_MAX_BYTES / 2 {
            return;
        }
        while self.entries.len() >= SHADER_CACHE_MAX_ENTRIES
            || self.total_bytes.saturating_add(approx_bytes) > SHADER_CACHE_MAX_BYTES
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.approx_bytes);
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(approx_bytes);
        self.entries.push_back(CachedShaderEntry {
            hash,
            bytecode: bytecode.to_vec(),
            sigs: sigs.to_vec(),
            translated,
            approx_bytes,
        });
    }
}

static SHADER_CACHE: OnceLock<Mutex<ShaderTranslationCache>> = OnceLock::new();

#[inline]
fn hash_shader_key(bytecode: &[u8], sigs: &[(u32, u32)]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let chunks = bytecode.chunks_exact(8);
    let rem = chunks.remainder();
    for c in chunks {
        let v = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for &b in rem {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for &(r, sv) in sigs {
        let v = (r as u64) | ((sv as u64) << 32);
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Errors produced during DXBC container parsing or SM4/SM5 instruction translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderTranslateError {
    TooShort,
    InvalidMagic,
    MissingShaderChunk,
    UnsupportedProgramType(u16),
    InvalidTokenStream,
}

/// Result of translating a DXBC shader blob to Gallium TGSI.
#[derive(Debug, Clone)]
pub struct TranslatedShader {
    pub stage: PipeShaderType,
    pub major_version: u8,
    pub minor_version: u8,
    pub tgsi_text: String,
    pub num_tokens: u32,
    /// `(d3d_srv_slot, d3d_sampler_slot)` pairings observed in `sample*` instructions.
    /// VirGL/OpenGL binds sampler states to combined texture unit `d3d_srv_slot`, so `UmdDevice`
    /// uses this table to bind the matching D3D11 sampler state onto each sampled SRV slot.
    pub sampler_pairs: Vec<(u32, u32)>,
    /// Bitmask of enabled `SV_ClipDistance` planes (`0..8`) written by this pre-rasterizer shader.
    /// D3D11 enables clip planes per shader output rather than in `D3D11_RASTERIZER_DESC`, so
    /// `UmdDevice` reflects this mask into `VIRGL_OBJ_RS_S3_CLIP_PLANE_ENABLE`.
    pub clip_dist_mask: u8,
    /// Compute shader thread-group shared memory (`DCL_TGSM_*`) size in bytes. Passed as
    /// `req_local_mem` in `VIRGL_OBJECT_SHADER` so `virglrenderer` emits `shared uint values[N]`.
    pub req_local_mem: u32,
    /// Compute shader fixed workgroup size (`[x, y, z]`) from `DCL_THREAD_GROUP`.
    pub cs_block_size: [u32; 3],
    /// Declared `(register_space, shader_register, tgsi_slot)` mappings for CBVs, SRVs,
    /// Samplers, and UAVs (populated for both SM 5.0 `space=0` and SM 5.1 multi-space shaders).
    pub cbv_bindings: Vec<(u32, u32, u32)>,
    pub srv_bindings: Vec<(u32, u32, u32)>,
    pub sampler_bindings: Vec<(u32, u32, u32)>,
    pub uav_bindings: Vec<(u32, u32, u32)>,
}

/// DXBC SM4/SM5 Program Types (`D3D10_SB_TOKENIZED_PROGRAM_TYPE`).
const PROG_PIXEL: u16 = 0;
const PROG_VERTEX: u16 = 1;
const PROG_GEOMETRY: u16 = 2;
const PROG_HULL: u16 = 3;
const PROG_DOMAIN: u16 = 4;
const PROG_COMPUTE: u16 = 5;

/// D3D10/11 SM4/SM5 opcodes (`D3D10_SB_OPCODE_TYPE`, verified against WDK `d3d11TokenizedProgramFormat.hpp`).
pub mod sm_opcode {
    pub const ADD: u32 = 0;
    pub const AND: u32 = 1;
    pub const BREAK: u32 = 2;
    pub const BREAKC: u32 = 3;
    pub const CALL: u32 = 4;
    pub const CALLC: u32 = 5;
    pub const CASE: u32 = 6;
    pub const CONTINUE: u32 = 7;
    pub const CONTINUEC: u32 = 8;
    pub const CUT: u32 = 9;
    pub const DEFAULT: u32 = 10;
    pub const DERIV_RTX: u32 = 11;
    pub const DERIV_RTY: u32 = 12;
    pub const DISCARD: u32 = 13;
    pub const DIV: u32 = 14;
    pub const DP2: u32 = 15;
    pub const DP3: u32 = 16;
    pub const DP4: u32 = 17;
    pub const ELSE: u32 = 18;
    pub const EMIT: u32 = 19;
    pub const EMITTHENCUT: u32 = 20;
    pub const ENDIF: u32 = 21;
    pub const ENDLOOP: u32 = 22;
    pub const ENDSWITCH: u32 = 23;
    pub const EQ: u32 = 24;
    pub const EXP: u32 = 25;
    pub const FRC: u32 = 26;
    pub const FTOI: u32 = 27;
    pub const FTOU: u32 = 28;
    pub const GE: u32 = 29;
    pub const IADD: u32 = 30;
    pub const IF: u32 = 31;
    pub const IEQ: u32 = 32;
    pub const IGE: u32 = 33;
    pub const ILT: u32 = 34;
    pub const IMAD: u32 = 35;
    pub const IMAX: u32 = 36;
    pub const IMIN: u32 = 37;
    pub const IMUL: u32 = 38;
    pub const INE: u32 = 39;
    pub const INEG: u32 = 40;
    pub const ISHL: u32 = 41;
    pub const ISHR: u32 = 42;
    pub const ITOF: u32 = 43;
    pub const LABEL: u32 = 44;
    pub const LD: u32 = 45;
    pub const LD_MS: u32 = 46;
    pub const LOG: u32 = 47;
    pub const LOOP: u32 = 48;
    pub const LT: u32 = 49;
    pub const MAD: u32 = 50;
    pub const MIN: u32 = 51;
    pub const MAX: u32 = 52;
    pub const CUSTOMDATA: u32 = 53;
    pub const MOV: u32 = 54;
    pub const MOVC: u32 = 55;
    pub const MUL: u32 = 56;
    pub const NE: u32 = 57;
    pub const NOP: u32 = 58;
    pub const NOT: u32 = 59;
    pub const OR: u32 = 60;
    pub const RESINFO: u32 = 61;
    pub const RET: u32 = 62;
    pub const RETC: u32 = 63;
    pub const ROUND_NE: u32 = 64;
    pub const ROUND_NI: u32 = 65;
    pub const ROUND_PI: u32 = 66;
    pub const ROUND_Z: u32 = 67;
    pub const RSQ: u32 = 68;
    pub const SAMPLE: u32 = 69;
    pub const SAMPLE_C: u32 = 70;
    pub const SAMPLE_C_LZ: u32 = 71;
    pub const SAMPLE_L: u32 = 72;
    pub const SAMPLE_D: u32 = 73;
    pub const SAMPLE_B: u32 = 74;
    pub const SQRT: u32 = 75;
    pub const SWITCH: u32 = 76;
    pub const SINCOS: u32 = 77;
    pub const UDIV: u32 = 78;
    pub const ULT: u32 = 79;
    pub const UGE: u32 = 80;
    pub const UMUL: u32 = 81;
    pub const UMAD: u32 = 82;
    pub const UMAX: u32 = 83;
    pub const UMIN: u32 = 84;
    pub const USHR: u32 = 85;
    pub const UTOF: u32 = 86;
    pub const XOR: u32 = 87;
    pub const DCL_RESOURCE: u32 = 88;
    pub const DCL_CONSTANT_BUFFER: u32 = 89;
    pub const DCL_SAMPLER: u32 = 90;
    pub const DCL_INDEX_RANGE: u32 = 91;
    pub const DCL_GS_OUTPUT_PRIMITIVE_TOPOLOGY: u32 = 92;
    pub const DCL_GS_INPUT_PRIMITIVE: u32 = 93;
    pub const DCL_MAX_OUTPUT_VERTEX_COUNT: u32 = 94;
    pub const DCL_INPUT: u32 = 95;
    pub const DCL_INPUT_SGV: u32 = 96;
    pub const DCL_INPUT_SIV: u32 = 97;
    pub const DCL_INPUT_PS: u32 = 98;
    pub const DCL_INPUT_PS_SGV: u32 = 99;
    pub const DCL_INPUT_PS_SIV: u32 = 100;
    pub const DCL_OUTPUT: u32 = 101;
    pub const DCL_OUTPUT_SGV: u32 = 102;
    pub const DCL_OUTPUT_SIV: u32 = 103;
    pub const DCL_TEMPS: u32 = 104;
    pub const DCL_INDEXABLE_TEMP: u32 = 105;
    pub const DCL_GLOBAL_FLAGS: u32 = 106;
    pub const LOD: u32 = 108;
    pub const GATHER4: u32 = 109;
    pub const SAMPLE_POS: u32 = 110;
    pub const SAMPLE_INFO: u32 = 111;
    pub const HS_DECLS: u32 = 113;
    pub const HS_CONTROL_POINT_PHASE: u32 = 114;
    pub const HS_FORK_PHASE: u32 = 115;
    pub const HS_JOIN_PHASE: u32 = 116;
    pub const DERIV_RTX_COARSE: u32 = 122;
    pub const DERIV_RTX_FINE: u32 = 123;
    pub const DERIV_RTY_COARSE: u32 = 124;
    pub const DERIV_RTY_FINE: u32 = 125;
    pub const GATHER4_C: u32 = 126;
    pub const GATHER4_PO: u32 = 127;
    pub const GATHER4_PO_C: u32 = 128;
    pub const RCP: u32 = 129;
    pub const F32TOF16: u32 = 130;
    pub const F16TOF32: u32 = 131;
    pub const UADDC: u32 = 132;
    pub const USUBB: u32 = 133;
    pub const COUNTBITS: u32 = 134;
    pub const FIRSTBIT_HI: u32 = 135;
    pub const FIRSTBIT_LO: u32 = 136;
    pub const FIRSTBIT_SHI: u32 = 137;
    pub const UBFE: u32 = 138;
    pub const IBFE: u32 = 139;
    pub const BFI: u32 = 140;
    pub const BFREV: u32 = 141;
    pub const SWAPC: u32 = 142;
    pub const DCL_INPUT_CONTROL_POINT_COUNT: u32 = 147;
    pub const DCL_OUTPUT_CONTROL_POINT_COUNT: u32 = 148;
    pub const DCL_TESS_DOMAIN: u32 = 149;
    pub const DCL_TESS_PARTITIONING: u32 = 150;
    pub const DCL_TESS_OUTPUT_PRIMITIVE: u32 = 151;
    pub const DCL_HS_MAX_TESSFACTOR: u32 = 152;
    pub const DCL_HS_FORK_PHASE_INSTANCE_COUNT: u32 = 153;
    pub const DCL_HS_JOIN_PHASE_INSTANCE_COUNT: u32 = 154;
    pub const SYNC: u32 = 190;
    pub const DCL_THREAD_GROUP: u32 = 155;
    pub const DCL_UAV_TYPED: u32 = 156;
    pub const DCL_UAV_RAW: u32 = 157;
    pub const DCL_UAV_STRUCTURED: u32 = 158;
    pub const DCL_TGSM_RAW: u32 = 159;
    pub const DCL_TGSM_STRUCTURED: u32 = 160;
    pub const DCL_RESOURCE_RAW: u32 = 161;
    pub const DCL_RESOURCE_STRUCTURED: u32 = 162;
    pub const LD_UAV_TYPED: u32 = 163;
    pub const STORE_UAV_TYPED: u32 = 164;
    pub const LD_RAW: u32 = 165;
    pub const STORE_RAW: u32 = 166;
    pub const LD_STRUCTURED: u32 = 167;
    pub const STORE_STRUCTURED: u32 = 168;
    pub const ATOMIC_AND: u32 = 169;
    pub const ATOMIC_OR: u32 = 170;
    pub const ATOMIC_XOR: u32 = 171;
    pub const ATOMIC_CMP_STORE: u32 = 172;
    pub const ATOMIC_IADD: u32 = 173;
    pub const ATOMIC_IMAX: u32 = 174;
    pub const ATOMIC_IMIN: u32 = 175;
    pub const ATOMIC_UMAX: u32 = 176;
    pub const ATOMIC_UMIN: u32 = 177;
    pub const IMM_ATOMIC_IADD: u32 = 180;
    pub const IMM_ATOMIC_AND: u32 = 181;
    pub const IMM_ATOMIC_OR: u32 = 182;
    pub const IMM_ATOMIC_XOR: u32 = 183;
    pub const IMM_ATOMIC_EXCH: u32 = 184;
    pub const IMM_ATOMIC_CMP_EXCH: u32 = 185;
    pub const IMM_ATOMIC_IMAX: u32 = 186;
    pub const IMM_ATOMIC_IMIN: u32 = 187;
    pub const IMM_ATOMIC_UMAX: u32 = 188;
    pub const IMM_ATOMIC_UMIN: u32 = 189;
}

/// Selected SM4/SM5 operand register types (`D3D10_SB_OPERAND_TYPE`).
pub mod sm_reg {
    pub const TEMP: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const OUTPUT: u32 = 2;
    pub const INDEXABLE_TEMP: u32 = 3;
    pub const IMMEDIATE32: u32 = 4;
    pub const IMMEDIATE64: u32 = 5;
    pub const SAMPLER: u32 = 6;
    pub const RESOURCE: u32 = 7;
    pub const CONSTANT_BUFFER: u32 = 8;
    pub const IMMEDIATE_CONSTANT_BUFFER: u32 = 9;
    pub const LABEL: u32 = 10;
    pub const INPUT_PRIMITIVEID: u32 = 11;
    pub const OUTPUT_DEPTH: u32 = 12;
    pub const NULL: u32 = 13;
    pub const RASTERIZER: u32 = 14;
    pub const OUTPUT_COVERAGE_MASK: u32 = 15;
    pub const STREAM: u32 = 16;
    pub const FUNCTION_BODY: u32 = 17;
    pub const FUNCTION_TABLE: u32 = 18;
    pub const INTERFACE: u32 = 19;
    pub const FUNCTION_INPUT: u32 = 20;
    pub const FUNCTION_OUTPUT: u32 = 21;
    pub const OUTPUT_CONTROL_POINT_ID: u32 = 22;
    pub const INPUT_FORK_INSTANCE_ID: u32 = 23;
    pub const INPUT_JOIN_INSTANCE_ID: u32 = 24;
    pub const INPUT_CONTROL_POINT: u32 = 25;
    pub const OUTPUT_CONTROL_POINT: u32 = 26;
    pub const INPUT_PATCH_CONSTANT: u32 = 27;
    pub const INPUT_DOMAIN_POINT: u32 = 28;
    pub const THIS_POINTER: u32 = 29;
    pub const UNORDERED_ACCESS_VIEW: u32 = 30;
    pub const THREAD_GROUP_SHARED_MEMORY: u32 = 31;
    pub const INPUT_THREAD_ID: u32 = 32;
    pub const INPUT_THREAD_GROUP_ID: u32 = 33;
    pub const INPUT_THREAD_ID_IN_GROUP: u32 = 34;
    pub const INPUT_COVERAGE_MASK: u32 = 35;
    pub const INPUT_THREAD_ID_IN_GROUP_FLATTENED: u32 = 36;
    pub const INPUT_GS_INSTANCE_ID: u32 = 37;
    pub const OUTPUT_DEPTH_GREATER_EQUAL: u32 = 38;
    pub const OUTPUT_DEPTH_LESS_EQUAL: u32 = 39;
    pub const CYCLE_COUNTER: u32 = 40;
}

/// D3D10/11 system-value semantic numbers (`D3D10_SB_NAME`).
mod sm_sv {
    pub const POSITION: u32 = 1;
    pub const CLIP_DISTANCE: u32 = 2;
    pub const CULL_DISTANCE: u32 = 3;
    pub const RENDER_TARGET_ARRAY_INDEX: u32 = 4;
    pub const VIEWPORT_ARRAY_INDEX: u32 = 5;
    pub const VERTEX_ID: u32 = 6;
    pub const PRIMITIVE_ID: u32 = 7;
    pub const INSTANCE_ID: u32 = 8;
    pub const IS_FRONT_FACE: u32 = 9;
    pub const SAMPLE_INDEX: u32 = 10;
    pub const FINAL_QUAD_U_EQ_0_EDGE_TESSFACTOR: u32 = 11;
    pub const FINAL_QUAD_V_EQ_0_EDGE_TESSFACTOR: u32 = 12;
    pub const FINAL_QUAD_U_EQ_1_EDGE_TESSFACTOR: u32 = 13;
    pub const FINAL_QUAD_V_EQ_1_EDGE_TESSFACTOR: u32 = 14;
    pub const FINAL_QUAD_U_INSIDE_TESSFACTOR: u32 = 15;
    pub const FINAL_QUAD_V_INSIDE_TESSFACTOR: u32 = 16;
    pub const FINAL_TRI_U_EQ_0_EDGE_TESSFACTOR: u32 = 17;
    pub const FINAL_TRI_V_EQ_0_EDGE_TESSFACTOR: u32 = 18;
    pub const FINAL_TRI_W_EQ_0_EDGE_TESSFACTOR: u32 = 19;
    pub const FINAL_TRI_INSIDE_TESSFACTOR: u32 = 20;
    pub const FINAL_LINE_DETAIL_TESSFACTOR: u32 = 21;
    pub const FINAL_LINE_DENSITY_TESSFACTOR: u32 = 22;
}

/// Translates either a full DXBC container (`b"DXBC"`) or raw SM4/SM5 DWORD token stream into TGSI.
pub fn translate_dxbc_to_tgsi(bytecode: &[u8]) -> Result<TranslatedShader, ShaderTranslateError> {
    translate_dxbc_to_tgsi_with_sigs(bytecode, &[])
}

/// Translates a DXBC container or raw SM4/SM5 DWORD token stream into TGSI using optional
/// `(register, D3D10_SB_NAME)` input signature overrides (from `D3D10DDIARG_STAGE_IO_SIGNATURES`
/// or `D3D11_1DDIARG_TESSELLATION_IO_SIGNATURES`).
pub fn translate_dxbc_to_tgsi_with_sigs(
    bytecode: &[u8],
    input_sys_values: &[(u32, u32)],
) -> Result<TranslatedShader, ShaderTranslateError> {
    if bytecode.len() < 8 {
        return Err(ShaderTranslateError::TooShort);
    }

    let key_hash = hash_shader_key(bytecode, input_sys_values);
    let cache_mutex = SHADER_CACHE.get_or_init(|| Mutex::new(ShaderTranslationCache::new()));
    if let Ok(guard) = cache_mutex.lock() {
        if let Some(hit) = guard.lookup(key_hash, bytecode, input_sys_values) {
            return Ok(hit);
        }
    }

    let mut extracted_sigs: Vec<(u32, u32)> = Vec::new();
    let shader_dwords = if &bytecode[0..4] == b"DXBC" {
        if input_sys_values.is_empty() {
            extracted_sigs = extract_dxbc_input_sys_values(bytecode);
        }
        extract_dxbc_shader_chunk(bytecode)?
    } else if bytecode.len() % 4 == 0 {
        bytes_to_dwords(bytecode)
    } else {
        return Err(ShaderTranslateError::InvalidMagic);
    };

    let sigs = if input_sys_values.is_empty() {
        extracted_sigs.as_slice()
    } else {
        input_sys_values
    };

    let translated = translate_sm_tokens(&shader_dwords, sigs)?;
    if let Ok(mut guard) = cache_mutex.lock() {
        guard.insert(key_hash, bytecode, input_sys_values, translated.clone());
    }
    Ok(translated)
}

fn extract_dxbc_input_sys_values(data: &[u8]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if data.len() < 32 {
        return out;
    }
    let chunk_count = u32::from_le_bytes(data[28..32].try_into().unwrap()) as usize;
    if 32 + chunk_count * 4 > data.len() {
        return out;
    }
    for i in 0..chunk_count {
        let off_pos = 32 + i * 4;
        let chunk_off =
            u32::from_le_bytes(data[off_pos..off_pos + 4].try_into().unwrap()) as usize;
        if chunk_off + 8 > data.len() {
            continue;
        }
        let fourcc = &data[chunk_off..chunk_off + 4];
        let chunk_len =
            u32::from_le_bytes(data[chunk_off + 4..chunk_off + 8].try_into().unwrap()) as usize;
        if (fourcc == b"ISGN" || fourcc == b"ISG1")
            && chunk_off + 8 + chunk_len <= data.len()
            && chunk_len >= 8
        {
            let payload = &data[chunk_off + 8..chunk_off + 8 + chunk_len];
            let elem_count = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
            let stride = if fourcc == b"ISG1" { 32 } else { 24 };
            let sv_off = if fourcc == b"ISG1" { 12 } else { 8 };
            let reg_off = if fourcc == b"ISG1" { 20 } else { 16 };
            for e in 0..elem_count.min(64) {
                let base = 8 + e * stride;
                if base + stride > payload.len() {
                    break;
                }
                let sv = u32::from_le_bytes(payload[base + sv_off..base + sv_off + 4].try_into().unwrap());
                let reg = u32::from_le_bytes(payload[base + reg_off..base + reg_off + 4].try_into().unwrap());
                if sv != 0 {
                    out.push((reg, sv));
                }
            }
            break;
        }
    }
    out
}

fn extract_dxbc_shader_chunk(data: &[u8]) -> Result<Vec<u32>, ShaderTranslateError> {
    // DXBC header: magic[4], hash[16], version[4], total_size[4], chunk_count[4] = 32 bytes
    if data.len() < 32 {
        return Err(ShaderTranslateError::TooShort);
    }
    let chunk_count = u32::from_le_bytes(data[28..32].try_into().unwrap()) as usize;
    if 32 + chunk_count * 4 > data.len() {
        return Err(ShaderTranslateError::InvalidTokenStream);
    }

    for i in 0..chunk_count {
        let off_pos = 32 + i * 4;
        let chunk_off =
            u32::from_le_bytes(data[off_pos..off_pos + 4].try_into().unwrap()) as usize;
        if chunk_off + 8 > data.len() {
            continue;
        }
        let fourcc = &data[chunk_off..chunk_off + 4];
        let chunk_len =
            u32::from_le_bytes(data[chunk_off + 4..chunk_off + 8].try_into().unwrap()) as usize;
        if (fourcc == b"SHDR" || fourcc == b"SHEX") && chunk_off + 8 + chunk_len <= data.len() {
            let payload = &data[chunk_off + 8..chunk_off + 8 + chunk_len];
            return Ok(bytes_to_dwords(payload));
        }
    }

    Err(ShaderTranslateError::MissingShaderChunk)
}

fn bytes_to_dwords(bytes: &[u8]) -> Vec<u32> {
    let count = bytes.len() / 4;
    let mut out = Vec::with_capacity(count);
    #[cfg(target_endian = "little")]
    unsafe {
        if count > 0 {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr() as *mut u8, count * 4);
            out.set_len(count);
        }
    }
    #[cfg(not(target_endian = "little"))]
    for c in bytes.chunks_exact(4) {
        out.push(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResTarget {
    Buffer,
    Tex1d,
    Tex2d,
    Tex2dMs,
    Tex3d,
    Cube,
    Tex1dArray,
    Tex2dArray,
    Tex2dMsArray,
    CubeArray,
}

impl ResTarget {
    fn from_d3d_dim(dim: u32) -> Self {
        match dim {
            1 => Self::Buffer,
            2 => Self::Tex1d,
            3 => Self::Tex2d,
            4 => Self::Tex2dMs,
            5 => Self::Tex3d,
            6 => Self::Cube,
            7 => Self::Tex1dArray,
            8 => Self::Tex2dArray,
            9 => Self::Tex2dMsArray,
            10 => Self::CubeArray,
            _ => Self::Tex2d,
        }
    }

    fn tgsi_name(self) -> &'static str {
        match self {
            Self::Buffer => "BUFFER",
            Self::Tex1d => "1D",
            Self::Tex2d => "2D",
            Self::Tex2dMs => "2D_MSAA",
            Self::Tex3d => "3D",
            Self::Cube => "CUBE",
            Self::Tex1dArray => "1D_ARRAY",
            Self::Tex2dArray => "2D_ARRAY",
            Self::Tex2dMsArray => "2D_ARRAY_MSAA",
            Self::CubeArray => "CUBEARRAY",
        }
    }

    fn shadow_tgsi_name(self) -> &'static str {
        match self {
            Self::Tex1d => "SHADOW1D",
            Self::Tex2d => "SHADOW2D",
            Self::Cube => "SHADOWCUBE",
            Self::Tex1dArray => "SHADOW1D_ARRAY",
            Self::Tex2dArray => "SHADOW2D_ARRAY",
            Self::CubeArray => "SHADOWCUBEARRAY",
            _ => "SHADOW2D",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImmEntry {
    Flt32([u32; 4]),
    Uint32([u32; 4]),
}

#[derive(Debug, Clone)]
struct IndexableTempInfo {
    array_id: u32,
    base_temp: u32,
    len: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HsPhase {
    None,
    Decls,
    ControlPoint,
    Fork,
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcOutTarget {
    TessOuter(u8), // channel 0..=3 (.x, .y, .z, .w)
    TessInner(u8), // channel 0..=1 (.x, .y)
    Patch(u32),    // PATCH[idx]
}

struct TranslateCtx {
    stage: PipeShaderType,
    immediates: Vec<ImmEntry>,
    zero_imm_idx: Option<u32>,
    icb_values: Vec<[u32; 4]>,
    icb_base_temp: u32,
    use_addr: bool,
    num_temps_declared: u32,
    scratch0: u32,
    scratch1: u32,
    scratch2: u32,
    fork_inst_temp: u32,
    pc_base_temp: u32,
    pc_out_count: u32,
    pc_array_id: u32,
    hs_phase: HsPhase,
    pc_out_targets: Vec<(u32, PcOutTarget)>,
    depth_out_idx: Option<u32>,
    sample_mask_out_idx: Option<u32>,
    max_out_idx: u32,
    res_targets: [ResTarget; 32],
    res_ret_types: [&'static str; 32],
    declared_sviews: u32,
    declared_samps: u32,
    cb_sizes: [u32; 16],
    /// Maps D3D11 input register `vN` to TGSI `SV[k]` when declared as `SV_VertexID` / `SV_InstanceID` / `SV_SampleIndex`.
    sv_input_map: Vec<(u32, u32)>,
    sv_decls: Vec<(u32, &'static str)>,
    next_sv_idx: u32,
    /// Indexable temp arrays (`x0`, `x1`, ...) mapped into `TEMP[base..base+len]`.
    xtemps: Vec<(u32, IndexableTempInfo)>,
    next_xtemp_array_id: u32,
    icb_array_id: u32,
    declared_in_mask: u64,
    declared_out_mask: u64,
    declared_buf_mask: u32,
    sampler_pairs: Vec<(u32, u32)>,
    clip_count: u32,
    cull_count: u32,
    clip_out_regs: [Option<u32>; 2],
    cull_out_regs: [Option<u32>; 2],
    clip_dist_mask: u8,
    num_clipdist_enabled: u32,
    num_culldist_enabled: u32,
    input_clip_count: u32,
    input_cull_count: u32,
    input_clip_regs: [Option<u32>; 2],
    input_cull_regs: [Option<u32>; 2],
    srv_strides: [u32; 32],
    uav_strides: [u32; 32],
    tgsm_offsets: [u32; 32],
    tgsm_strides: [u32; 32],
    has_shared_mem: bool,
    req_local_mem: u32,
    cs_block_size: [u32; 3],
    cs_sys_temp: u32,
    uses_global_tid: bool,
    uses_flat_tid: bool,
    /// True when translating SM 5.1 (`major > 5 || (major == 5 && minor >= 1)`).
    is_sm51: bool,
    /// True while decoding the target operand of a `DCL_*` resource/CBV/sampler/UAV instruction.
    in_decl: bool,
    /// SM 5.1 `(range_id, lower_reg, space, tgsi_base_slot)` range tables.
    sm51_cbv_ranges: Vec<(u32, u32, u32, u32)>,
    sm51_srv_ranges: Vec<(u32, u32, u32, u32)>,
    sm51_samp_ranges: Vec<(u32, u32, u32, u32)>,
    sm51_uav_ranges: Vec<(u32, u32, u32, u32)>,
    used_cbv_slots: u32,
    used_srv_slots: u32,
    used_samp_slots: u32,
    used_uav_slots: u32,
    /// Recorded `(space, shader_reg, tgsi_slot)` bindings exported on `TranslatedShader`.
    cbv_bindings: Vec<(u32, u32, u32)>,
    srv_bindings: Vec<(u32, u32, u32)>,
    sampler_bindings: Vec<(u32, u32, u32)>,
    uav_bindings: Vec<(u32, u32, u32)>,
}

impl TranslateCtx {
    fn new(stage: PipeShaderType, is_sm51: bool) -> Self {
        Self {
            stage,
            immediates: Vec::new(),
            zero_imm_idx: None,
            icb_values: Vec::new(),
            icb_base_temp: 0,
            use_addr: false,
            num_temps_declared: 0,
            scratch0: 0,
            scratch1: 1,
            scratch2: 2,
            fork_inst_temp: 3,
            pc_base_temp: 0,
            pc_out_count: 0,
            pc_array_id: 0,
            hs_phase: HsPhase::None,
            pc_out_targets: Vec::new(),
            depth_out_idx: None,
            sample_mask_out_idx: None,
            max_out_idx: 0,
            res_targets: [ResTarget::Tex2d; 32],
            res_ret_types: ["FLOAT"; 32],
            declared_sviews: 0,
            declared_samps: 0,
            cb_sizes: [0; 16],
            sv_input_map: Vec::new(),
            sv_decls: Vec::new(),
            next_sv_idx: 0,
            xtemps: Vec::new(),
            next_xtemp_array_id: 1,
            icb_array_id: 1,
            declared_in_mask: 0,
            declared_out_mask: 0,
            declared_buf_mask: 0,
            sampler_pairs: Vec::new(),
            clip_count: 0,
            cull_count: 0,
            clip_out_regs: [None; 2],
            cull_out_regs: [None; 2],
            clip_dist_mask: 0,
            num_clipdist_enabled: 0,
            num_culldist_enabled: 0,
            input_clip_count: 0,
            input_cull_count: 0,
            input_clip_regs: [None; 2],
            input_cull_regs: [None; 2],
            srv_strides: [0; 32],
            uav_strides: [0; 32],
            tgsm_offsets: [0; 32],
            tgsm_strides: [0; 32],
            has_shared_mem: false,
            req_local_mem: 0,
            cs_block_size: [1, 1, 1],
            cs_sys_temp: 0,
            uses_global_tid: false,
            uses_flat_tid: false,
            is_sm51,
            in_decl: false,
            sm51_cbv_ranges: Vec::new(),
            sm51_srv_ranges: Vec::new(),
            sm51_samp_ranges: Vec::new(),
            sm51_uav_ranges: Vec::new(),
            used_cbv_slots: 0,
            used_srv_slots: 0,
            used_samp_slots: 0,
            used_uav_slots: 0,
            cbv_bindings: Vec::new(),
            srv_bindings: Vec::new(),
            sampler_bindings: Vec::new(),
            uav_bindings: Vec::new(),
        }
    }

    fn alloc_contiguous_slots(used_mask: &mut u32, max_slots: u32, prefer_base: u32, count: u32) -> u32 {
        let count = count.clamp(1, max_slots);
        let range_mask = if count >= 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        if prefer_base.saturating_add(count) <= max_slots {
            let m = range_mask << prefer_base;
            if (*used_mask & m) == 0 {
                *used_mask |= m;
                return prefer_base;
            }
        }
        for base in 0..=max_slots.saturating_sub(count) {
            let m = range_mask << base;
            if (*used_mask & m) == 0 {
                *used_mask |= m;
                return base;
            }
        }
        prefer_base.min(max_slots.saturating_sub(1))
    }

    fn record_binding(list: &mut Vec<(u32, u32, u32)>, space: u32, reg: u32, slot: u32) {
        if !list.iter().any(|&(s, r, _)| s == space && r == reg) {
            list.push((space, reg, slot));
        }
    }

    fn register_sm51_cbv_range(&mut self, range_id: u32, lower: u32, upper: u32, space: u32) -> (u32, u32) {
        let span = if upper == u32::MAX || upper < lower {
            1u32
        } else {
            upper.saturating_sub(lower).saturating_add(1).min(16)
        };
        let prefer = if space == 0 { lower } else { u32::MAX };
        let base = Self::alloc_contiguous_slots(&mut self.used_cbv_slots, 16, prefer, span);
        self.sm51_cbv_ranges.push((range_id, lower, space, base));
        for i in 0..span {
            Self::record_binding(&mut self.cbv_bindings, space, lower + i, base + i);
        }
        (base, span)
    }

    fn register_sm51_srv_range(&mut self, range_id: u32, lower: u32, upper: u32, space: u32) -> (u32, u32) {
        let span = if upper == u32::MAX || upper < lower {
            1u32
        } else {
            upper.saturating_sub(lower).saturating_add(1).min(32)
        };
        let prefer = if space == 0 { lower } else { u32::MAX };
        let base = Self::alloc_contiguous_slots(&mut self.used_srv_slots, 32, prefer, span);
        self.sm51_srv_ranges.push((range_id, lower, space, base));
        for i in 0..span {
            Self::record_binding(&mut self.srv_bindings, space, lower + i, base + i);
        }
        (base, span)
    }

    fn register_sm51_samp_range(&mut self, range_id: u32, lower: u32, upper: u32, space: u32) -> (u32, u32) {
        let span = if upper == u32::MAX || upper < lower {
            1u32
        } else {
            upper.saturating_sub(lower).saturating_add(1).min(32)
        };
        let prefer = if space == 0 { lower } else { u32::MAX };
        let base = Self::alloc_contiguous_slots(&mut self.used_samp_slots, 32, prefer, span);
        self.sm51_samp_ranges.push((range_id, lower, space, base));
        for i in 0..span {
            Self::record_binding(&mut self.sampler_bindings, space, lower + i, base + i);
        }
        (base, span)
    }

    fn register_sm51_uav_range(&mut self, range_id: u32, lower: u32, upper: u32, space: u32) -> (u32, u32) {
        let span = if upper == u32::MAX || upper < lower {
            1u32
        } else {
            upper.saturating_sub(lower).saturating_add(1).min(32)
        };
        let prefer = if space == 0 { lower } else { u32::MAX };
        let base = Self::alloc_contiguous_slots(&mut self.used_uav_slots, 32, prefer, span);
        self.sm51_uav_ranges.push((range_id, lower, space, base));
        for i in 0..span {
            Self::record_binding(&mut self.uav_bindings, space, lower + i, base + i);
        }
        (base, span)
    }

    fn resolve_sm51_slot(ranges: &[(u32, u32, u32, u32)], range_id: u32, reg: u32, max_slot: u32) -> u32 {
        for &(rid, lower, _space, base) in ranges {
            if rid == range_id {
                return base.saturating_add(reg.saturating_sub(lower)).min(max_slot);
            }
        }
        reg.min(max_slot)
    }

    fn alloc_clip_out_slot(&mut self, reg_idx: u32, write_mask: u8) -> u32 {
        let slot = if self.clip_out_regs[0] == Some(reg_idx) {
            0u32
        } else if self.clip_out_regs[1] == Some(reg_idx) {
            1u32
        } else {
            let s = self.clip_count.min(1);
            if self.clip_count < 2 {
                self.clip_out_regs[s as usize] = Some(reg_idx);
            }
            self.clip_count += 1;
            s
        };
        let eff_mask = if write_mask == 0 { 0x0f } else { write_mask & 0x0f };
        for comp in 0..4u32 {
            if (eff_mask & (1u8 << comp)) != 0 {
                let plane = slot * 4 + comp;
                if plane < 8 {
                    self.clip_dist_mask |= 1u8 << plane;
                    self.num_clipdist_enabled = self.num_clipdist_enabled.max(plane + 1);
                }
            }
        }
        slot
    }

    fn alloc_cull_out_slot(&mut self, reg_idx: u32, write_mask: u8) -> u32 {
        let slot = if self.cull_out_regs[0] == Some(reg_idx) {
            0u32
        } else if self.cull_out_regs[1] == Some(reg_idx) {
            1u32
        } else {
            let s = self.cull_count.min(1);
            if self.cull_count < 2 {
                self.cull_out_regs[s as usize] = Some(reg_idx);
            }
            self.cull_count += 1;
            s
        };
        let eff_mask = if write_mask == 0 { 0x0f } else { write_mask & 0x0f };
        for comp in 0..4u32 {
            if (eff_mask & (1u8 << comp)) != 0 {
                let plane = slot * 4 + comp;
                if plane < 8 {
                    self.num_culldist_enabled = self.num_culldist_enabled.max(plane + 1);
                }
            }
        }
        slot
    }

    fn alloc_clip_in_slot(&mut self, reg_idx: u32) -> u32 {
        if self.input_clip_regs[0] == Some(reg_idx) {
            return 0;
        }
        if self.input_clip_regs[1] == Some(reg_idx) {
            return 1;
        }
        let s = self.input_clip_count.min(1);
        if self.input_clip_count < 2 {
            self.input_clip_regs[s as usize] = Some(reg_idx);
        }
        self.input_clip_count += 1;
        s
    }

    fn alloc_cull_in_slot(&mut self, reg_idx: u32) -> u32 {
        if self.input_cull_regs[0] == Some(reg_idx) {
            return 0;
        }
        if self.input_cull_regs[1] == Some(reg_idx) {
            return 1;
        }
        let s = self.input_cull_count.min(1);
        if self.input_cull_count < 2 {
            self.input_cull_regs[s as usize] = Some(reg_idx);
        }
        self.input_cull_count += 1;
        s
    }

    fn alloc_sv(&mut self, semantic: &'static str) -> u32 {
        for &(idx, sem) in &self.sv_decls {
            if sem == semantic {
                return idx;
            }
        }
        let idx = self.next_sv_idx;
        self.next_sv_idx += 1;
        self.sv_decls.push((idx, semantic));
        idx
    }

    fn add_imm_raw(&mut self, vals: [u32; 4], prefer_uint: bool) -> u32 {
        let is_bad_float = vals.iter().any(|&bits| {
            let exp = (bits >> 23) & 0xff;
            let mant = bits & 0x7fffff;
            // Subnormal (e.g., integer 1, 2, 3...) or NaN/Inf (e.g., 0xFFFFFFFF): MUST emit UINT32!
            (exp == 0 && mant != 0) || exp == 0xff
        });
        let entry = if prefer_uint || is_bad_float {
            ImmEntry::Uint32(vals)
        } else {
            ImmEntry::Flt32(vals)
        };
        if let Some(pos) = self.immediates.iter().position(|e| *e == entry) {
            return pos as u32;
        }
        let idx = self.immediates.len() as u32;
        self.immediates.push(entry);
        idx
    }

    fn zero_imm(&mut self) -> u32 {
        if let Some(idx) = self.zero_imm_idx {
            return idx;
        }
        let idx = self.add_imm_raw([0, 0, 0, 0], true);
        self.zero_imm_idx = Some(idx);
        idx
    }

    fn record_sampler_pair(&mut self, res_slot: u32, samp_slot: u32) {
        if !self.sampler_pairs.contains(&(res_slot, samp_slot)) {
            self.sampler_pairs.push((res_slot, samp_slot));
        }
        if res_slot < 32 {
            self.declared_samps |= 1u32 << res_slot;
        }
    }

    fn record_cb_access(&mut self, d3d_slot: u32, elem: u32) {
        let s = d3d_slot as usize;
        if s < self.cb_sizes.len() {
            let need = elem.saturating_add(1);
            if need > self.cb_sizes[s] {
                self.cb_sizes[s] = need;
            }
        }
    }

    fn get_or_alloc_depth_out(&mut self) -> u32 {
        if let Some(idx) = self.depth_out_idx {
            return idx;
        }
        let idx = self.max_out_idx.saturating_add(1);
        self.max_out_idx = idx;
        self.depth_out_idx = Some(idx);
        idx
    }

    fn get_or_alloc_sample_mask_out(&mut self) -> u32 {
        if let Some(idx) = self.sample_mask_out_idx {
            return idx;
        }
        let idx = self.max_out_idx.saturating_add(1);
        self.max_out_idx = idx;
        self.sample_mask_out_idx = Some(idx);
        idx
    }

    fn record_pc_out(&mut self, reg_idx: u32, target: PcOutTarget) {
        for (existing_reg, existing_target) in &mut self.pc_out_targets {
            if *existing_reg == reg_idx {
                *existing_target = target;
                return;
            }
        }
        self.pc_out_targets.push((reg_idx, target));
    }

    fn lookup_xtemp(&self, x_idx: u32) -> Option<&IndexableTempInfo> {
        for (k, info) in &self.xtemps {
            if *k == x_idx {
                return Some(info);
            }
        }
        None
    }

    fn lookup_sv_for_input(&self, in_idx: u32) -> Option<u32> {
        for &(k, sv) in &self.sv_input_map {
            if k == in_idx {
                return Some(sv);
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
struct RelIndex {
    reg_expr: String,
}

#[derive(Debug, Clone)]
struct DecodedOperand {
    reg_type: u32,
    index_dim: u8,
    index: u32,
    secondary_index: u32,
    tertiary_index: u32,
    rel_dim0: Option<RelIndex>,
    rel_dim1: Option<RelIndex>,
    mask: u8,
    swizzle: [u8; 4],
    is_swizzle: bool,
    negate: bool,
    abs: bool,
}

impl DecodedOperand {
    fn is_null(&self) -> bool {
        self.reg_type == sm_reg::NULL
    }

    /// Emits `UARL ADDR[0].x, <rel>` if this operand uses relative indexing, and returns the TGSI register name.
    fn materialize_base(&self, ctx: &mut TranslateCtx, body: &mut String) -> String {
        match self.reg_type {
            sm_reg::TEMP => format!("TEMP[{}]", self.index),
            sm_reg::INPUT | sm_reg::INPUT_CONTROL_POINT => {
                if self.index_dim >= 2
                    && matches!(
                        ctx.stage,
                        PipeShaderType::TessCtrl
                            | PipeShaderType::TessEval
                            | PipeShaderType::Geometry
                    )
                {
                    if let Some(rel) = &self.rel_dim0 {
                        ctx.use_addr = true;
                        if self.index == 0 {
                            writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        } else {
                            let off_imm = ctx.add_imm_raw([self.index; 4], true);
                            let sc2 = ctx.scratch2;
                            writeln!(
                                body,
                                "  0: UADD TEMP[{sc2}].x, {}, IMM[{off_imm}].xxxx",
                                rel.reg_expr
                            )
                            .ok();
                            writeln!(body, "  0: UARL ADDR[0].x, TEMP[{sc2}].xxxx").ok();
                        }
                        format!("IN[ADDR[0].x][{}]", self.secondary_index)
                    } else {
                        format!("IN[{}][{}]", self.index, self.secondary_index)
                    }
                } else if self.reg_type == sm_reg::INPUT {
                    if let Some(sv_idx) = ctx.lookup_sv_for_input(self.index) {
                        format!("SV[{sv_idx}]")
                    } else if let Some(rel) = &self.rel_dim0 {
                        ctx.use_addr = true;
                        writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        if self.index == 0 {
                            "IN[ADDR[0].x]".to_string()
                        } else {
                            format!("IN[ADDR[0].x+{}]", self.index)
                        }
                    } else {
                        format!("IN[{}]", self.index)
                    }
                } else {
                    format!("IN[{}]", self.index)
                }
            }
            sm_reg::OUTPUT_CONTROL_POINT => {
                if self.index_dim >= 2 {
                    if let Some(rel) = &self.rel_dim0 {
                        ctx.use_addr = true;
                        writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        format!("OUT[ADDR[0].x][{}]", self.secondary_index)
                    } else {
                        format!("OUT[{}][{}]", self.index, self.secondary_index)
                    }
                } else {
                    format!("OUT[{}]", self.index)
                }
            }
            sm_reg::OUTPUT => {
                if ctx.stage == PipeShaderType::TessCtrl
                    && matches!(ctx.hs_phase, HsPhase::Fork | HsPhase::Join)
                    && ctx.pc_out_count > 0
                {
                    let base = ctx.pc_base_temp;
                    let arr_id = ctx.pc_array_id;
                    if let Some(rel) = &self.rel_dim0 {
                        ctx.use_addr = true;
                        writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        let off = base + self.index;
                        format!("TEMP[ADDR[0].x+{off}]({arr_id})")
                    } else {
                        let clamped = self.index.min(ctx.pc_out_count.saturating_sub(1));
                        format!("TEMP[{}]", base + clamped)
                    }
                } else {
                    if self.index > ctx.max_out_idx {
                        ctx.max_out_idx = self.index;
                    }
                    format!("OUT[{}]", self.index)
                }
            }
            sm_reg::OUTPUT_DEPTH
            | sm_reg::OUTPUT_DEPTH_GREATER_EQUAL
            | sm_reg::OUTPUT_DEPTH_LESS_EQUAL => {
                let d_idx = ctx.get_or_alloc_depth_out();
                format!("OUT[{d_idx}]")
            }
            sm_reg::OUTPUT_COVERAGE_MASK => {
                let m_idx = ctx.get_or_alloc_sample_mask_out();
                format!("OUT[{m_idx}]")
            }
            sm_reg::INPUT_COVERAGE_MASK => {
                // On 1-sample VirGL FBOs (no `GL_NV_framebuffer_mixed_samples`), `gl_SampleMaskIn[0]`
                // only sets bit 0 (`0x1`) for covered fragments. Direct2D TIR (`ForcedSampleCount=16`)
                // accumulates 16-bit coverage masks via `LogicOp XOR/OR` and divides `POPC(mask)` by 16;
                // scaling `SV[sv] * 0xFFFF` yields full 16-bit coverage (`0xFFFF`) for covered fragments
                // while preserving exact XOR even-odd winding (`0xFFFF ^ 0xFFFF == 0`).
                let sv = ctx.alloc_sv("SAMPLEMASK");
                let mask16 = ctx.add_imm_raw([0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF], true);
                let sc2 = ctx.scratch2;
                writeln!(
                    body,
                    "  0: UMUL TEMP[{sc2}], SV[{sv}].xxxx, IMM[{mask16}]"
                )
                .ok();
                format!("TEMP[{sc2}]")
            }
            sm_reg::OUTPUT_CONTROL_POINT_ID => {
                let sv = ctx.alloc_sv("INVOCATIONID");
                format!("SV[{sv}]")
            }
            sm_reg::INPUT_FORK_INSTANCE_ID | sm_reg::INPUT_JOIN_INSTANCE_ID => {
                format!("TEMP[{}]", ctx.fork_inst_temp)
            }
            sm_reg::INPUT_DOMAIN_POINT => {
                let sv = ctx.alloc_sv("TESSCOORD");
                format!("SV[{sv}]")
            }
            sm_reg::IMMEDIATE32 => format!("IMM[{}]", self.index),
            sm_reg::SAMPLER => format!("SAMP[{}]", self.index),
            sm_reg::RESOURCE => format!("SAMP[{}]", self.index),
            sm_reg::CONSTANT_BUFFER => {
                // Shift D3D11 cb0..cb13 -> VirGL CONST[1]..CONST[14] because `virglrenderer`
                // treats `CONST[0]` as legacy inline uniforms rather than UBOs!
                let virgl_cb = self.index + 1;
                if let Some(rel) = &self.rel_dim1 {
                    ctx.use_addr = true;
                    ctx.record_cb_access(self.index, self.secondary_index.max(15));
                    writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                    if self.secondary_index == 0 {
                        format!("CONST[{virgl_cb}][ADDR[0].x]")
                    } else {
                        format!("CONST[{virgl_cb}][ADDR[0].x+{}]", self.secondary_index)
                    }
                } else {
                    ctx.record_cb_access(self.index, self.secondary_index);
                    format!("CONST[{virgl_cb}][{}]", self.secondary_index)
                }
            }
            sm_reg::INDEXABLE_TEMP => {
                if let Some(info) = ctx.lookup_xtemp(self.index).cloned() {
                    if let Some(rel) = &self.rel_dim1 {
                        ctx.use_addr = true;
                        writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        let off = info.base_temp + self.secondary_index;
                        format!("TEMP[ADDR[0].x+{off}]({})", info.array_id)
                    } else {
                        let off = info.base_temp + self.secondary_index.min(info.len.saturating_sub(1));
                        format!("TEMP[{off}]")
                    }
                } else {
                    format!("TEMP[{}]", ctx.scratch1)
                }
            }
            sm_reg::IMMEDIATE_CONSTANT_BUFFER => {
                if !ctx.icb_values.is_empty() {
                    let base = ctx.icb_base_temp;
                    let arr_id = ctx.icb_array_id;
                    if let Some(rel) = &self.rel_dim0 {
                        ctx.use_addr = true;
                        writeln!(body, "  0: UARL ADDR[0].x, {}", rel.reg_expr).ok();
                        let off = base + self.index;
                        format!("TEMP[ADDR[0].x+{off}]({arr_id})")
                    } else {
                        let off = base + (self.index as usize).min(ctx.icb_values.len() - 1) as u32;
                        format!("TEMP[{off}]")
                    }
                } else {
                    let z = ctx.zero_imm();
                    format!("IMM[{z}]")
                }
            }
            sm_reg::INPUT_PRIMITIVEID => {
                let sv = ctx.alloc_sv("PRIM_ID");
                format!("SV[{sv}]")
            }
            sm_reg::INPUT_THREAD_ID => {
                ctx.uses_global_tid = true;
                format!("TEMP[{}]", ctx.cs_sys_temp)
            }
            sm_reg::INPUT_THREAD_GROUP_ID => {
                let sv = ctx.alloc_sv("BLOCK_ID");
                format!("SV[{sv}]")
            }
            sm_reg::INPUT_THREAD_ID_IN_GROUP => {
                let sv = ctx.alloc_sv("THREAD_ID");
                format!("SV[{sv}]")
            }
            sm_reg::INPUT_THREAD_ID_IN_GROUP_FLATTENED => {
                ctx.uses_flat_tid = true;
                format!("TEMP[{}]", ctx.cs_sys_temp)
            }
            sm_reg::THREAD_GROUP_SHARED_MEMORY => {
                ctx.has_shared_mem = true;
                "MEMORY[0]".to_string()
            }
            sm_reg::UNORDERED_ACCESS_VIEW => format!("BUFFER[{}]", self.index),
            _ => format!("TEMP[{}]", ctx.scratch1),
        }
    }

    fn fmt_dst(&self, ctx: &mut TranslateCtx, body: &mut String) -> String {
        let mut s = self.materialize_base(ctx, body);
        if matches!(
            self.reg_type,
            sm_reg::OUTPUT_DEPTH
                | sm_reg::OUTPUT_DEPTH_GREATER_EQUAL
                | sm_reg::OUTPUT_DEPTH_LESS_EQUAL
        ) {
            s.push_str(".z");
            return s;
        }
        if self.mask != 0 && self.mask != 0x0f {
            s.push('.');
            if (self.mask & 1) != 0 {
                s.push('x');
            }
            if (self.mask & 2) != 0 {
                s.push('y');
            }
            if (self.mask & 4) != 0 {
                s.push('z');
            }
            if (self.mask & 8) != 0 {
                s.push('w');
            }
        }
        s
    }

    fn fmt_src_bare(&self, ctx: &mut TranslateCtx, body: &mut String) -> String {
        let mut core = self.materialize_base(ctx, body);
        if self.reg_type == sm_reg::INPUT_THREAD_ID_IN_GROUP_FLATTENED {
            core.push_str(".wwww");
            return core;
        }
        if self.is_swizzle && self.swizzle != [0, 1, 2, 3] {
            const CH: [char; 4] = ['x', 'y', 'z', 'w'];
            core.push('.');
            for &c in &self.swizzle {
                core.push(CH[(c & 3) as usize]);
            }
        }
        core
    }

    fn fmt_src(&self, ctx: &mut TranslateCtx, body: &mut String) -> String {
        let mut core = self.fmt_src_bare(ctx, body);
        if self.abs {
            core = format!("|{core}|");
        }
        if self.negate {
            core = format!("-{core}");
        }
        core
    }

    /// Formats an integer/bitwise source operand for TGSI integer opcodes (`UADD`, `UMUL`, `AND`,
    /// `ISLT`, etc.). In SM4/SM5 DXBC, `-r0` on an integer op means two's-complement integer
    /// negation (`INEG`), whereas TGSI's unary `-` modifier on `vrend_shader.c` flips the IEEE-754
    /// float sign bit (`floatBitsToUint(-temp)`). Lower `abs`/`negate` explicitly via `IABS`/`INEG`.
    fn fmt_int_src(&self, ctx: &mut TranslateCtx, body: &mut String, scratch: u32) -> String {
        if !self.abs && !self.negate {
            return self.fmt_src_bare(ctx, body);
        }
        let mut cur = self.fmt_src_bare(ctx, body);
        if self.abs {
            writeln!(body, "  0: IABS TEMP[{scratch}], {cur}").ok();
            cur = format!("TEMP[{scratch}]");
        }
        if self.negate {
            writeln!(body, "  0: INEG TEMP[{scratch}], {cur}").ok();
            cur = format!("TEMP[{scratch}]");
        }
        cur
    }
}

fn lookup_input_sv(input_sys_values: &[(u32, u32)], reg: u32) -> u32 {
    for &(r, sv) in input_sys_values {
        if r == reg {
            return sv;
        }
    }
    0
}

fn translate_sm_tokens(
    tokens: &[u32],
    input_sys_values: &[(u32, u32)],
) -> Result<TranslatedShader, ShaderTranslateError> {
    if tokens.len() < 2 {
        return Err(ShaderTranslateError::InvalidTokenStream);
    }

    let ver_tok = tokens[0];
    let prog_type = ((ver_tok >> 16) & 0xffff) as u16;
    let major = ((ver_tok >> 4) & 0xf) as u8;
    let minor = (ver_tok & 0xf) as u8;
    let declared_len = tokens[1] as usize;

    let (stage, header_tag) = match prog_type {
        PROG_VERTEX => (PipeShaderType::Vertex, "VERT"),
        PROG_PIXEL => (PipeShaderType::Fragment, "FRAG"),
        PROG_GEOMETRY => (PipeShaderType::Geometry, "GEOM"),
        PROG_HULL => (PipeShaderType::TessCtrl, "TESS_CTRL"),
        PROG_DOMAIN => (PipeShaderType::TessEval, "TESS_EVAL"),
        PROG_COMPUTE => (PipeShaderType::Compute, "COMP"),
        other => return Err(ShaderTranslateError::UnsupportedProgramType(other)),
    };

    let limit = declared_len.min(tokens.len());
    let is_sm51 = major > 5 || (major == 5 && minor >= 1);
    let mut ctx = TranslateCtx::new(stage, is_sm51);

    let mut tcs_vertices_out = 1u32;
    let mut tes_prim_mode = 4u32; // PIPE_PRIM_TRIANGLES
    let mut tes_spacing = 2u32; // PIPE_TESS_SPACING_EQUAL
    let mut tes_vertex_order_cw = 1u32;
    let mut tes_point_mode = false;
    let mut has_hs_join_phase = false;
    let mut max_switch_depth = 0u32;

    // Pass 1: Pre-scan declarations (`DCL_TEMPS`, `DCL_INDEXABLE_TEMP`, `CUSTOMDATA` ICB,
    // tessellation properties, and maximum `SWITCH` nesting depth) so scratch TEMPs,
    // switch selector TEMPs, indexable TEMP arrays, patch-constant arrays, and ICB arrays
    // never overlap.
    {
        let mut scan_pos = 2usize;
        let mut scan_phase = HsPhase::None;
        let mut cur_switch_depth = 0u32;
        while scan_pos < limit {
            let op_tok = tokens[scan_pos];
            let opcode = op_tok & 0x7ff;
            let inst_len = if opcode == sm_opcode::CUSTOMDATA {
                if scan_pos + 1 < limit {
                    tokens[scan_pos + 1] as usize
                } else {
                    break;
                }
            } else {
                ((op_tok >> 24) & 0x7f) as usize
            };
            if inst_len == 0 || scan_pos + inst_len > limit {
                break;
            }
            let inst = &tokens[scan_pos..scan_pos + inst_len];
            scan_pos += inst_len;

            match opcode {
                sm_opcode::HS_DECLS => scan_phase = HsPhase::Decls,
                sm_opcode::HS_CONTROL_POINT_PHASE => scan_phase = HsPhase::ControlPoint,
                sm_opcode::HS_FORK_PHASE => scan_phase = HsPhase::Fork,
                sm_opcode::HS_JOIN_PHASE => {
                    scan_phase = HsPhase::Join;
                    has_hs_join_phase = true;
                }
                sm_opcode::DCL_OUTPUT_CONTROL_POINT_COUNT => {
                    tcs_vertices_out = ((op_tok >> 11) & 0x3f).max(1);
                }
                sm_opcode::DCL_TESS_DOMAIN => {
                    tes_prim_mode = match (op_tok >> 11) & 0x3 {
                        1 => 1, // PIPE_PRIM_LINES (isolines)
                        2 => 4, // PIPE_PRIM_TRIANGLES
                        3 => 7, // PIPE_PRIM_QUADS
                        _ => 4,
                    };
                }
                sm_opcode::DCL_TESS_PARTITIONING => {
                    tes_spacing = match (op_tok >> 11) & 0x7 {
                        3 => 0, // PIPE_TESS_SPACING_FRACTIONAL_ODD
                        4 => 1, // PIPE_TESS_SPACING_FRACTIONAL_EVEN
                        _ => 2, // PIPE_TESS_SPACING_EQUAL (integer / pow2)
                    };
                }
                sm_opcode::DCL_TESS_OUTPUT_PRIMITIVE => {
                    match (op_tok >> 11) & 0x7 {
                        1 => tes_point_mode = true,
                        4 => tes_vertex_order_cw = 0, // triangle_ccw
                        _ => tes_vertex_order_cw = 1, // triangle_cw
                    }
                }
                sm_opcode::DCL_OUTPUT | sm_opcode::DCL_OUTPUT_SIV | sm_opcode::DCL_OUTPUT_SGV
                    if stage == PipeShaderType::TessCtrl
                        && matches!(scan_phase, HsPhase::Fork | HsPhase::Join) =>
                {
                    if let Some((op, _)) = decode_operand(inst, 1, &mut ctx, false) {
                        if op.reg_type == sm_reg::OUTPUT {
                            let need = op.index.saturating_add(1).min(32);
                            if need > ctx.pc_out_count {
                                ctx.pc_out_count = need;
                            }
                        }
                    }
                }
                sm_opcode::DCL_TEMPS => {
                    if inst.len() >= 2 && inst[1] > ctx.num_temps_declared {
                        ctx.num_temps_declared = inst[1];
                    }
                }
                sm_opcode::DCL_INDEXABLE_TEMP => {
                    // Format: op_tok, reg_index, num_temps, num_components
                    if inst.len() >= 4 {
                        let x_idx = inst[1];
                        let x_len = inst[2].max(1);
                        let arr_id = ctx.next_xtemp_array_id;
                        ctx.next_xtemp_array_id += 1;
                        ctx.xtemps.push((
                            x_idx,
                            IndexableTempInfo {
                                array_id: arr_id,
                                base_temp: 0, // assigned after pass 1
                                len: x_len,
                            },
                        ));
                    }
                }
                sm_opcode::CUSTOMDATA => {
                    // Class in bits 11..31; class 3 = D3D10_SB_CUSTOMDATA_DCL_IMMEDIATE_CONSTANT_BUFFER
                    let class = (op_tok >> 11) & 0x1f_ffff;
                    if class == 3 && inst.len() > 2 {
                        let payload = &inst[2..];
                        for chunk in payload.chunks(4) {
                            let mut v = [0u32; 4];
                            for (i, &w) in chunk.iter().enumerate() {
                                v[i] = w;
                            }
                            ctx.icb_values.push(v);
                        }
                    }
                }
                sm_opcode::SWITCH => {
                    cur_switch_depth = cur_switch_depth.saturating_add(1);
                    if cur_switch_depth > max_switch_depth {
                        max_switch_depth = cur_switch_depth;
                    }
                }
                sm_opcode::ENDSWITCH => {
                    cur_switch_depth = cur_switch_depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }

    // Assign non-overlapping TEMP ranges:
    //   [0 .. num_temps_declared)       -> shader's r0..rN
    //   [scratch0..scratch2]            -> 3 internal scratch registers
    //   [fork_inst_temp]                -> TCS fork/join loop counter (if TessCtrl)
    //   [xtemp arrays ...]              -> each DCL_INDEXABLE_TEMP as TEMP(array_id)
    //   [pc_base_temp .. +pc_out_count] -> TCS patch-constant TEMP array
    //   [icb_base_temp .. +icb.len()]   -> DCL_IMMEDIATE_CONSTANT_BUFFER as TEMP(array_id)
    ctx.scratch0 = ctx.num_temps_declared;
    ctx.scratch1 = ctx.num_temps_declared + 1;
    ctx.scratch2 = ctx.num_temps_declared + 2;
    let mut next_temp = ctx.num_temps_declared + 3;
    if stage == PipeShaderType::TessCtrl {
        ctx.fork_inst_temp = next_temp;
        next_temp += 1;
    }
    if stage == PipeShaderType::Compute {
        ctx.cs_sys_temp = next_temp;
        next_temp += 1;
    }
    let switch_base_temp = next_temp;
    next_temp += max_switch_depth;
    let total_plain_temps = next_temp;
    for (_, info) in &mut ctx.xtemps {
        info.base_temp = next_temp;
        next_temp += info.len;
    }
    if ctx.pc_out_count > 0 {
        ctx.pc_base_temp = next_temp;
        ctx.pc_array_id = ctx.next_xtemp_array_id;
        ctx.next_xtemp_array_id += 1;
        next_temp += ctx.pc_out_count;
    }
    ctx.icb_base_temp = next_temp;
    ctx.icb_array_id = ctx.next_xtemp_array_id;

    let mut decls = String::with_capacity(512);
    let mut io_decls = String::with_capacity(512);
    let mut body = String::with_capacity(limit.saturating_mul(16).min(256 * 1024));

    writeln!(&mut decls, "{header_tag}").ok();
    match stage {
        PipeShaderType::Fragment => {
            // Direct3D 11 SV_Position uses upper-left origin and half-integer pixel centers (0.5, 0.5).
            writeln!(&mut decls, "PROPERTY FS_COORD_ORIGIN UPPER_LEFT").ok();
            writeln!(&mut decls, "PROPERTY FS_COORD_PIXEL_CENTER HALF_INTEGER").ok();
        }
        PipeShaderType::TessCtrl => {
            writeln!(&mut decls, "PROPERTY TCS_VERTICES_OUT {tcs_vertices_out}").ok();
        }
        PipeShaderType::TessEval => {
            writeln!(&mut decls, "PROPERTY TES_PRIM_MODE {tes_prim_mode}").ok();
            writeln!(&mut decls, "PROPERTY TES_SPACING {tes_spacing}").ok();
            writeln!(&mut decls, "PROPERTY TES_VERTEX_ORDER_CW {tes_vertex_order_cw}").ok();
            if tes_point_mode {
                writeln!(&mut decls, "PROPERTY TES_POINT_MODE 1").ok();
            }
        }
        _ => {}
    }

    // Populate ICB temp array at entry of shader if `DCL_IMMEDIATE_CONSTANT_BUFFER` was present.
    if !ctx.icb_values.is_empty() {
        let base = ctx.icb_base_temp;
        for (i, &vals) in ctx.icb_values.clone().iter().enumerate() {
            let imm_idx = ctx.add_imm_raw(vals, false);
            writeln!(&mut body, "  0: MOV TEMP[{}], IMM[{imm_idx}]", base + i as u32).ok();
        }
    }

    let mut pos = 2usize;
    let mut emitted_ops = 0u32;
    let mut cf_depth = 0u32;
    let mut in_fork_guard = false;
    let mut in_fork_loop = false;
    let mut has_cp_phase = false;
    let mut emitted_barrier = false;
    let mut switch_stack: Vec<(u32, bool)> = Vec::new();

    while pos < limit {
        let op_tok = tokens[pos];
        let opcode = op_tok & 0x7ff;
        let inst_len = if opcode == sm_opcode::CUSTOMDATA {
            if pos + 1 < limit {
                tokens[pos + 1] as usize
            } else {
                break;
            }
        } else {
            ((op_tok >> 24) & 0x7f) as usize
        };
        if inst_len == 0 || pos + inst_len > limit {
            break;
        }
        let inst = &tokens[pos..pos + inst_len];
        pos += inst_len;

        if opcode == sm_opcode::CUSTOMDATA {
            // Already extracted in Pass 1
            continue;
        }

        let sat = (op_tok & (1 << 13)) != 0;
        let sat_suffix = if sat { "_SAT" } else { "" };
        // Bit 18: D3D10_SB_INSTRUCTION_TEST_BOOLEAN (0 = TEST_ZERO, 1 = TEST_NONZERO)
        let test_nz = ((op_tok >> 18) & 1) != 0;

        // Parse extended opcode tokens (bit 31 set), e.g., AOFFIMMI texel offsets
        let mut op_idx = 1usize;
        if (op_tok & (1 << 31)) != 0 {
            while op_idx < inst.len() {
                let ext = inst[op_idx];
                op_idx += 1;
                if (ext & (1 << 31)) == 0 {
                    break;
                }
            }
        }

        match opcode {
            sm_opcode::DCL_GLOBAL_FLAGS
            | sm_opcode::NOP
            | sm_opcode::DCL_TEMPS
            | sm_opcode::DCL_INDEXABLE_TEMP
            | sm_opcode::DCL_INDEX_RANGE
            | sm_opcode::DCL_GS_INPUT_PRIMITIVE
            | sm_opcode::DCL_GS_OUTPUT_PRIMITIVE_TOPOLOGY
            | sm_opcode::DCL_MAX_OUTPUT_VERTEX_COUNT
            | sm_opcode::DCL_INPUT_CONTROL_POINT_COUNT
            | sm_opcode::DCL_OUTPUT_CONTROL_POINT_COUNT
            | sm_opcode::DCL_TESS_DOMAIN
            | sm_opcode::DCL_TESS_PARTITIONING
            | sm_opcode::DCL_TESS_OUTPUT_PRIMITIVE
            | sm_opcode::DCL_HS_MAX_TESSFACTOR
            => {}

            sm_opcode::HS_DECLS => {
                ctx.hs_phase = HsPhase::Decls;
            }
            sm_opcode::HS_CONTROL_POINT_PHASE => {
                ctx.hs_phase = HsPhase::ControlPoint;
                has_cp_phase = true;
            }
            sm_opcode::HS_FORK_PHASE | sm_opcode::HS_JOIN_PHASE => {
                if in_fork_loop {
                    let one_imm = ctx.add_imm_raw([1, 1, 1, 1], true);
                    let ft = ctx.fork_inst_temp;
                    writeln!(
                        &mut body,
                        "  0: UADD TEMP[{ft}].x, TEMP[{ft}].xxxx, IMM[{one_imm}].xxxx\n  0: ENDLOOP"
                    )
                    .ok();
                    in_fork_loop = false;
                }
                if opcode == sm_opcode::HS_JOIN_PHASE && has_cp_phase && !emitted_barrier && !in_fork_guard {
                    writeln!(&mut body, "  0: BARRIER").ok();
                    emitted_barrier = true;
                } else if has_hs_join_phase && has_cp_phase && !emitted_barrier && !in_fork_guard {
                    writeln!(&mut body, "  0: BARRIER").ok();
                    emitted_barrier = true;
                }
                if !in_fork_guard {
                    let inv_sv = ctx.alloc_sv("INVOCATIONID");
                    let zero = ctx.zero_imm();
                    let sc2 = ctx.scratch2;
                    writeln!(
                        &mut body,
                        "  0: USEQ TEMP[{sc2}].x, SV[{inv_sv}].xxxx, IMM[{zero}].xxxx\n  0: UIF TEMP[{sc2}].xxxx"
                    )
                    .ok();
                    in_fork_guard = true;
                }
                ctx.hs_phase = if opcode == sm_opcode::HS_JOIN_PHASE {
                    HsPhase::Join
                } else {
                    HsPhase::Fork
                };
            }
            sm_opcode::DCL_HS_FORK_PHASE_INSTANCE_COUNT
            | sm_opcode::DCL_HS_JOIN_PHASE_INSTANCE_COUNT => {
                let count = inst.get(op_idx).copied().unwrap_or(1);
                if count > 1 && stage == PipeShaderType::TessCtrl {
                    let zero = ctx.zero_imm();
                    let lim_imm = ctx.add_imm_raw([count, count, count, count], true);
                    let ft = ctx.fork_inst_temp;
                    let sc2 = ctx.scratch2;
                    writeln!(
                        &mut body,
                        "  0: MOV TEMP[{ft}].x, IMM[{zero}].xxxx\n  0: BGNLOOP\n  0: USGE TEMP[{sc2}].x, TEMP[{ft}].xxxx, IMM[{lim_imm}].xxxx\n  0: UIF TEMP[{sc2}].xxxx\n  0: BRK\n  0: ENDIF"
                    )
                    .ok();
                    in_fork_loop = true;
                }
            }

            sm_opcode::DCL_INPUT => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    match op.reg_type {
                        sm_reg::INPUT_COVERAGE_MASK => {
                            let _ = ctx.alloc_sv("SAMPLEMASK");
                        }
                        sm_reg::OUTPUT_CONTROL_POINT_ID => {
                            let _ = ctx.alloc_sv("INVOCATIONID");
                        }
                        sm_reg::INPUT_DOMAIN_POINT => {
                            let _ = ctx.alloc_sv("TESSCOORD");
                        }
                        sm_reg::INPUT | sm_reg::INPUT_CONTROL_POINT => {
                            let is_2d_stage = matches!(
                                stage,
                                PipeShaderType::TessCtrl
                                    | PipeShaderType::TessEval
                                    | PipeShaderType::Geometry
                            );
                            let attr = if is_2d_stage && op.index_dim >= 2 {
                                op.secondary_index
                            } else {
                                op.index
                            };
                            if attr < 64 {
                                let bit = 1u64 << attr;
                                if (ctx.declared_in_mask & bit) == 0 {
                                    ctx.declared_in_mask |= bit;
                                    if is_2d_stage {
                                        let sv = lookup_input_sv(input_sys_values, attr);
                                        let sem = match sv {
                                            sm_sv::POSITION => "POSITION".to_string(),
                                            sm_sv::CLIP_DISTANCE => {
                                                let c = ctx.input_clip_count;
                                                ctx.input_clip_count += 1;
                                                format!("CLIPDIST[{c}]")
                                            }
                                            sm_sv::CULL_DISTANCE => {
                                                let c = ctx.input_cull_count;
                                                ctx.input_cull_count += 1;
                                                format!("CULLDIST[{c}]")
                                            }
                                            _ => format!("GENERIC[{attr}]"),
                                        };
                                        writeln!(&mut io_decls, "DCL IN[][{attr}], {sem}").ok();
                                    } else {
                                        writeln!(&mut io_decls, "DCL IN[{attr}]").ok();
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            sm_opcode::DCL_INPUT_SGV | sm_opcode::DCL_INPUT_SIV => {
                if let Some((op, next_idx)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    let sv = inst.get(next_idx).copied().unwrap_or(0);
                    match sv {
                        sm_sv::VERTEX_ID => {
                            let sv_idx = ctx.alloc_sv("VERTEXID_NOBASE");
                            ctx.sv_input_map.push((op.index, sv_idx));
                        }
                        sm_sv::INSTANCE_ID => {
                            let sv_idx = ctx.alloc_sv("INSTANCEID");
                            ctx.sv_input_map.push((op.index, sv_idx));
                        }
                        sm_sv::PRIMITIVE_ID => {
                            let sv_idx = ctx.alloc_sv("PRIM_ID");
                            ctx.sv_input_map.push((op.index, sv_idx));
                        }
                        _ => {
                            if op.reg_type == sm_reg::INPUT && op.index < 64 {
                                let bit = 1u64 << op.index;
                                if (ctx.declared_in_mask & bit) == 0 {
                                    ctx.declared_in_mask |= bit;
                                    writeln!(&mut io_decls, "DCL IN[{}]", op.index).ok();
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::DCL_INPUT_PS => {
                let interp_mode = (op_tok >> 11) & 0xf;
                let interp = match interp_mode {
                    1 => "CONSTANT",
                    4 | 5 | 7 => "LINEAR",
                    _ => "PERSPECTIVE",
                };
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if op.index < 64 {
                        let bit = 1u64 << op.index;
                        if (ctx.declared_in_mask & bit) == 0 {
                            ctx.declared_in_mask |= bit;
                            // Use exact register index `op.index` for GENERIC[op.index] so VS OUT[k]
                            // ALWAYS links 1-to-1 with PS IN[k]!
                            writeln!(
                                &mut io_decls,
                                "DCL IN[{}], GENERIC[{}], {interp}",
                                op.index, op.index
                            )
                            .ok();
                        }
                    }
                }
            }
            sm_opcode::DCL_INPUT_PS_SIV | sm_opcode::DCL_INPUT_PS_SGV => {
                if let Some((op, next_idx)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    let sv = inst.get(next_idx).copied().unwrap_or(0);
                    match sv {
                        sm_sv::POSITION => {
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(&mut io_decls, "DCL IN[{}], POSITION, LINEAR", op.index)
                                    .ok();
                            }
                        }
                        sm_sv::IS_FRONT_FACE => {
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(&mut io_decls, "DCL IN[{}], FACE, CONSTANT", op.index)
                                    .ok();
                            }
                        }
                        sm_sv::PRIMITIVE_ID => {
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(&mut io_decls, "DCL IN[{}], PRIM_ID, CONSTANT", op.index)
                                    .ok();
                            }
                        }
                        sm_sv::SAMPLE_INDEX => {
                            let sv_idx = ctx.alloc_sv("SAMPLEID");
                            ctx.sv_input_map.push((op.index, sv_idx));
                        }
                        sm_sv::CLIP_DISTANCE => {
                            let c = ctx.alloc_clip_in_slot(op.index);
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(&mut io_decls, "DCL IN[{}], CLIPDIST[{c}], PERSPECTIVE", op.index)
                                    .ok();
                            }
                        }
                        sm_sv::CULL_DISTANCE => {
                            let c = ctx.alloc_cull_in_slot(op.index);
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(&mut io_decls, "DCL IN[{}], CULLDIST[{c}], PERSPECTIVE", op.index)
                                    .ok();
                            }
                        }
                        _ => {
                            if op.index < 64 && (ctx.declared_in_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_in_mask |= 1u64 << op.index;
                                writeln!(
                                    &mut io_decls,
                                    "DCL IN[{}], GENERIC[{}], LINEAR",
                                    op.index, op.index
                                )
                                .ok();
                            }
                        }
                    }
                }
            }
            sm_opcode::DCL_OUTPUT => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if matches!(
                        op.reg_type,
                        sm_reg::OUTPUT_DEPTH
                            | sm_reg::OUTPUT_DEPTH_GREATER_EQUAL
                            | sm_reg::OUTPUT_DEPTH_LESS_EQUAL
                    ) {
                        let _ = ctx.get_or_alloc_depth_out();
                    } else if op.reg_type == sm_reg::OUTPUT_COVERAGE_MASK {
                        let _ = ctx.get_or_alloc_sample_mask_out();
                    } else if op.reg_type == sm_reg::OUTPUT {
                        if stage == PipeShaderType::TessCtrl
                            && matches!(ctx.hs_phase, HsPhase::Fork | HsPhase::Join)
                        {
                            ctx.record_pc_out(op.index, PcOutTarget::Patch(op.index));
                        } else {
                            if op.index > ctx.max_out_idx {
                                ctx.max_out_idx = op.index;
                            }
                            if op.index < 64 && (ctx.declared_out_mask & (1u64 << op.index)) == 0 {
                                ctx.declared_out_mask |= 1u64 << op.index;
                                if stage == PipeShaderType::Fragment {
                                    writeln!(
                                        &mut io_decls,
                                        "DCL OUT[{}], COLOR[{}]",
                                        op.index, op.index
                                    )
                                    .ok();
                                } else if stage == PipeShaderType::TessCtrl {
                                    writeln!(
                                        &mut io_decls,
                                        "DCL OUT[][{}], GENERIC[{}]",
                                        op.index, op.index
                                    )
                                    .ok();
                                } else {
                                    // Use exact register index `op.index` for GENERIC[op.index] so VS OUT[k]
                                    // matches PS IN[k] even if SV_Position is not in o0!
                                    writeln!(
                                        &mut io_decls,
                                        "DCL OUT[{}], GENERIC[{}]",
                                        op.index, op.index
                                    )
                                    .ok();
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::DCL_OUTPUT_SIV | sm_opcode::DCL_OUTPUT_SGV => {
                if let Some((op, next_idx)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    let sv = inst.get(next_idx).copied().unwrap_or(0);
                    if stage == PipeShaderType::TessCtrl
                        && matches!(ctx.hs_phase, HsPhase::Fork | HsPhase::Join)
                    {
                        let target = match sv {
                            sm_sv::FINAL_TRI_U_EQ_0_EDGE_TESSFACTOR
                            | sm_sv::FINAL_QUAD_U_EQ_0_EDGE_TESSFACTOR
                            | sm_sv::FINAL_LINE_DENSITY_TESSFACTOR => PcOutTarget::TessOuter(0),
                            sm_sv::FINAL_TRI_V_EQ_0_EDGE_TESSFACTOR
                            | sm_sv::FINAL_QUAD_V_EQ_0_EDGE_TESSFACTOR
                            | sm_sv::FINAL_LINE_DETAIL_TESSFACTOR => PcOutTarget::TessOuter(1),
                            sm_sv::FINAL_TRI_W_EQ_0_EDGE_TESSFACTOR
                            | sm_sv::FINAL_QUAD_U_EQ_1_EDGE_TESSFACTOR => PcOutTarget::TessOuter(2),
                            sm_sv::FINAL_QUAD_V_EQ_1_EDGE_TESSFACTOR => PcOutTarget::TessOuter(3),
                            sm_sv::FINAL_TRI_INSIDE_TESSFACTOR
                            | sm_sv::FINAL_QUAD_U_INSIDE_TESSFACTOR => PcOutTarget::TessInner(0),
                            sm_sv::FINAL_QUAD_V_INSIDE_TESSFACTOR => PcOutTarget::TessInner(1),
                            _ => PcOutTarget::Patch(op.index),
                        };
                        ctx.record_pc_out(op.index, target);
                    } else {
                        if op.index > ctx.max_out_idx {
                            ctx.max_out_idx = op.index;
                        }
                        // Always accumulate clip/cull plane masks even when `fxc.exe` emits
                        // multiple scalar `dcl_output_siv oN.x / .y / .z / .w, clip_distance`
                        // declarations targeting the same output register.
                        let clip_or_cull_slot = if stage != PipeShaderType::Fragment {
                            match sv {
                                sm_sv::CLIP_DISTANCE => Some((true, ctx.alloc_clip_out_slot(op.index, op.mask))),
                                sm_sv::CULL_DISTANCE => Some((false, ctx.alloc_cull_out_slot(op.index, op.mask))),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        if op.index < 64 && (ctx.declared_out_mask & (1u64 << op.index)) == 0 {
                            ctx.declared_out_mask |= 1u64 << op.index;
                            let sem = if stage == PipeShaderType::Fragment {
                                "COLOR[0]".to_string()
                            } else {
                                match sv {
                                    sm_sv::POSITION => "POSITION".to_string(),
                                    sm_sv::CLIP_DISTANCE => {
                                        let c = clip_or_cull_slot.map_or(0, |(_, s)| s);
                                        format!("CLIPDIST[{c}]")
                                    }
                                    sm_sv::CULL_DISTANCE => {
                                        let c = clip_or_cull_slot.map_or(0, |(_, s)| s);
                                        format!("CULLDIST[{c}]")
                                    }
                                    sm_sv::RENDER_TARGET_ARRAY_INDEX => "LAYER".to_string(),
                                    sm_sv::VIEWPORT_ARRAY_INDEX => "VIEWPORT_INDEX".to_string(),
                                    _ => format!("GENERIC[{}]", op.index),
                                }
                            };
                            if stage == PipeShaderType::TessCtrl {
                                writeln!(&mut io_decls, "DCL OUT[][{}], {sem}", op.index).ok();
                            } else {
                                writeln!(&mut io_decls, "DCL OUT[{}], {sem}", op.index).ok();
                            }
                        }
                    }
                }
            }
            sm_opcode::DCL_CONSTANT_BUFFER => {
                ctx.in_decl = true;
                let decoded = decode_operand(inst, op_idx, &mut ctx, false);
                ctx.in_decl = false;
                if let Some((op, next_idx)) = decoded {
                    if ctx.is_sm51 && op.index_dim >= 3 {
                        let cb_size = inst.get(next_idx).copied().unwrap_or(1).max(1);
                        let space = inst.get(next_idx + 1).copied().unwrap_or(0);
                        let (base, span) = ctx.register_sm51_cbv_range(
                            op.index,
                            op.secondary_index,
                            op.tertiary_index,
                            space,
                        );
                        for i in 0..span {
                            ctx.record_cb_access(base + i, cb_size - 1);
                        }
                    } else {
                        let count = op.secondary_index.max(1);
                        if op.index < 16 {
                            ctx.used_cbv_slots |= 1u32 << op.index;
                            TranslateCtx::record_binding(&mut ctx.cbv_bindings, 0, op.index, op.index);
                        }
                        ctx.record_cb_access(op.index, count - 1);
                    }
                }
            }
            sm_opcode::DCL_SAMPLER => {
                // Samplers are declared per sampled texture unit in `declared_samps` so
                // VirGL combined texture-sampler units match D3D11/D3D12 `tN` slots cleanly.
                ctx.in_decl = true;
                let decoded = decode_operand(inst, op_idx, &mut ctx, false);
                ctx.in_decl = false;
                if let Some((op, next_idx)) = decoded {
                    if ctx.is_sm51 && op.index_dim >= 3 {
                        let space = inst.get(next_idx).copied().unwrap_or(0);
                        let (base, span) = ctx.register_sm51_samp_range(
                            op.index,
                            op.secondary_index,
                            op.tertiary_index,
                            space,
                        );
                        for i in 0..span {
                            if base + i < 32 {
                                ctx.declared_samps |= 1u32 << (base + i);
                            }
                        }
                    } else if op.index < 32 {
                        ctx.used_samp_slots |= 1u32 << op.index;
                        TranslateCtx::record_binding(&mut ctx.sampler_bindings, 0, op.index, op.index);
                        ctx.declared_samps |= 1u32 << op.index;
                    }
                }
            }
            sm_opcode::DCL_RESOURCE => {
                let dim = (op_tok >> 11) & 0x1f;
                let target = ResTarget::from_d3d_dim(dim);
                ctx.in_decl = true;
                let decoded = decode_operand(inst, op_idx, &mut ctx, false);
                ctx.in_decl = false;
                if let Some((op, next_idx)) = decoded {
                    let ret_tok = inst.get(next_idx).copied().unwrap_or(0);
                    let ret_kind = ret_tok & 0xf;
                    let ret_str = match ret_kind {
                        3 => "SINT",
                        4 => "UINT",
                        _ => "FLOAT",
                    };
                    if ctx.is_sm51 && op.index_dim >= 3 {
                        let space = inst.get(next_idx + 1).copied().unwrap_or(0);
                        let (base, span) = ctx.register_sm51_srv_range(
                            op.index,
                            op.secondary_index,
                            op.tertiary_index,
                            space,
                        );
                        for i in 0..span {
                            let slot = (base + i) as usize;
                            if slot < 32 {
                                ctx.res_targets[slot] = target;
                                ctx.res_ret_types[slot] = ret_str;
                                ctx.declared_sviews |= 1u32 << slot;
                                ctx.declared_samps |= 1u32 << slot;
                            }
                        }
                    } else {
                        let slot = op.index as usize;
                        if slot < 32 {
                            ctx.used_srv_slots |= 1u32 << slot;
                            TranslateCtx::record_binding(&mut ctx.srv_bindings, 0, op.index, op.index);
                            ctx.res_targets[slot] = target;
                            ctx.res_ret_types[slot] = ret_str;
                            ctx.declared_sviews |= 1u32 << slot;
                            ctx.declared_samps |= 1u32 << slot;
                        }
                    }
                }
            }
            sm_opcode::DCL_RESOURCE_RAW | sm_opcode::DCL_RESOURCE_STRUCTURED => {
                ctx.in_decl = true;
                let decoded = decode_operand(inst, op_idx, &mut ctx, false);
                ctx.in_decl = false;
                if let Some((op, next_idx)) = decoded {
                    let (stride, space_idx) = if opcode == sm_opcode::DCL_RESOURCE_STRUCTURED {
                        (inst.get(next_idx).copied().unwrap_or(0), next_idx + 1)
                    } else {
                        (0u32, next_idx)
                    };
                    if ctx.is_sm51 && op.index_dim >= 3 {
                        let space = inst.get(space_idx).copied().unwrap_or(0);
                        let (base, span) = ctx.register_sm51_srv_range(
                            op.index,
                            op.secondary_index,
                            op.tertiary_index,
                            space,
                        );
                        for i in 0..span {
                            let slot = (base + i) as usize;
                            if slot < 32 {
                                ctx.res_targets[slot] = ResTarget::Buffer;
                                ctx.res_ret_types[slot] = "UINT";
                                ctx.declared_sviews |= 1u32 << slot;
                                ctx.declared_samps |= 1u32 << slot;
                                ctx.srv_strides[slot] = stride;
                            }
                        }
                    } else {
                        let slot = op.index as usize;
                        if slot < 32 {
                            ctx.used_srv_slots |= 1u32 << slot;
                            TranslateCtx::record_binding(&mut ctx.srv_bindings, 0, op.index, op.index);
                            ctx.res_targets[slot] = ResTarget::Buffer;
                            ctx.res_ret_types[slot] = "UINT";
                            ctx.declared_sviews |= 1u32 << slot;
                            ctx.declared_samps |= 1u32 << slot;
                            ctx.srv_strides[slot] = stride;
                        }
                    }
                }
            }
            sm_opcode::DCL_THREAD_GROUP => {
                if op_idx + 2 < inst.len() {
                    let bx = inst[op_idx].max(1);
                    let by = inst[op_idx + 1].max(1);
                    let bz = inst[op_idx + 2].max(1);
                    ctx.cs_block_size = [bx, by, bz];
                    writeln!(
                        &mut io_decls,
                        "PROPERTY CS_FIXED_BLOCK_WIDTH {bx}\nPROPERTY CS_FIXED_BLOCK_HEIGHT {by}\nPROPERTY CS_FIXED_BLOCK_DEPTH {bz}"
                    )
                    .ok();
                }
            }
            sm_opcode::DCL_UAV_TYPED | sm_opcode::DCL_UAV_RAW | sm_opcode::DCL_UAV_STRUCTURED => {
                ctx.in_decl = true;
                let decoded = decode_operand(inst, op_idx, &mut ctx, false);
                ctx.in_decl = false;
                if let Some((op, next_idx)) = decoded {
                    let (stride, space_idx) = match opcode {
                        sm_opcode::DCL_UAV_STRUCTURED => {
                            (inst.get(next_idx).copied().unwrap_or(0), next_idx + 1)
                        }
                        sm_opcode::DCL_UAV_TYPED => (0u32, next_idx + 1),
                        _ => (0u32, next_idx),
                    };
                    if ctx.is_sm51 && op.index_dim >= 3 {
                        let space = inst.get(space_idx).copied().unwrap_or(0);
                        let (base, span) = ctx.register_sm51_uav_range(
                            op.index,
                            op.secondary_index,
                            op.tertiary_index,
                            space,
                        );
                        for i in 0..span {
                            let slot = (base + i) as usize;
                            if slot < 32 {
                                if (ctx.declared_buf_mask & (1u32 << slot)) == 0 {
                                    ctx.declared_buf_mask |= 1u32 << slot;
                                    writeln!(&mut io_decls, "DCL BUFFER[{slot}]").ok();
                                }
                                ctx.uav_strides[slot] = stride;
                            }
                        }
                    } else {
                        let slot = op.index as usize;
                        if slot < 32 {
                            ctx.used_uav_slots |= 1u32 << slot;
                            TranslateCtx::record_binding(&mut ctx.uav_bindings, 0, op.index, op.index);
                            if (ctx.declared_buf_mask & (1u32 << slot)) == 0 {
                                ctx.declared_buf_mask |= 1u32 << slot;
                                writeln!(&mut io_decls, "DCL BUFFER[{slot}]").ok();
                            }
                            ctx.uav_strides[slot] = stride;
                        }
                    }
                }
            }
            sm_opcode::DCL_TGSM_RAW => {
                if let Some((op, next_idx)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    let slot = op.index as usize;
                    let byte_count = inst.get(next_idx).copied().unwrap_or(4).max(4);
                    let aligned_base = (ctx.req_local_mem.saturating_add(3)) & !3;
                    let aligned_size = (byte_count.saturating_add(3)) & !3;
                    if slot < 32 {
                        ctx.tgsm_offsets[slot] = aligned_base;
                        ctx.tgsm_strides[slot] = 0;
                    }
                    ctx.req_local_mem = aligned_base.saturating_add(aligned_size);
                    ctx.has_shared_mem = true;
                }
            }
            sm_opcode::DCL_TGSM_STRUCTURED => {
                if let Some((op, next_idx)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    let slot = op.index as usize;
                    let stride = inst.get(next_idx).copied().unwrap_or(4).max(4);
                    let count = inst.get(next_idx + 1).copied().unwrap_or(1).max(1);
                    let byte_count = stride.saturating_mul(count).max(4);
                    let aligned_base = (ctx.req_local_mem.saturating_add(3)) & !3;
                    let aligned_size = (byte_count.saturating_add(3)) & !3;
                    if slot < 32 {
                        ctx.tgsm_offsets[slot] = aligned_base;
                        ctx.tgsm_strides[slot] = stride;
                    }
                    ctx.req_local_mem = aligned_base.saturating_add(aligned_size);
                    ctx.has_shared_mem = true;
                }
            }

            // --- Unary float & integer ops ---
            sm_opcode::MOV => {
                emit_unary(&format!("MOV{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::RCP => {
                emit_unary(&format!("RCP{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::RSQ => {
                emit_unary(&format!("RSQ{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::SQRT => {
                emit_unary(&format!("SQRT{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::FRC => {
                emit_unary("FRC", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::EXP => {
                emit_unary(&format!("EX2{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::LOG => {
                emit_unary(&format!("LG2{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_NE => {
                emit_unary("ROUND", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_NI => {
                emit_unary("FLR", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_PI => {
                emit_unary("CEIL", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_Z => {
                emit_unary("TRUNC", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::INEG => {
                emit_unary("INEG", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::F32TOF16 => {
                // `virglrenderer` TGSI does not implement `F2H`; preserve bits via `MOV`.
                emit_unary("MOV", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::F16TOF32 => {
                // `virglrenderer` TGSI does not implement `H2F`; preserve bits via `MOV`.
                emit_unary("MOV", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::COUNTBITS => {
                emit_unary("POPC", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::FIRSTBIT_HI => {
                emit_unary("UMSB", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::FIRSTBIT_LO => {
                emit_unary("LSB", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::FIRSTBIT_SHI => {
                emit_unary("IMSB", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::BFREV => {
                emit_unary("BREV", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::DERIV_RTX | sm_opcode::DERIV_RTX_COARSE | sm_opcode::DERIV_RTX_FINE => {
                emit_unary("DDX", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::DERIV_RTY | sm_opcode::DERIV_RTY_COARSE | sm_opcode::DERIV_RTY_FINE => {
                emit_unary("DDY", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::ITOF => {
                emit_unary("I2F", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::UTOF => {
                emit_unary("U2F", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::FTOI => {
                emit_unary("F2I", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::FTOU => {
                emit_unary("F2U", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::NOT => {
                emit_unary("NOT", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }

            // --- SINCOS (2 destinations, either may be NULL) ---
            sm_opcode::SINCOS => {
                if let Some((dst_sin, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((dst_cos, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((src, _)) = decode_operand(inst, n2, &mut ctx, false) {
                            let src_s = src.fmt_src(&mut ctx, &mut body);
                            if !dst_sin.is_null() {
                                let d = dst_sin.fmt_dst(&mut ctx, &mut body);
                                writeln!(&mut body, "  0: SIN {d}, {src_s}").ok();
                                emitted_ops += 1;
                            }
                            if !dst_cos.is_null() {
                                let d = dst_cos.fmt_dst(&mut ctx, &mut body);
                                writeln!(&mut body, "  0: COS {d}, {src_s}").ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }

            // --- Binary float ops ---
            sm_opcode::ADD => {
                emit_binary(&format!("ADD{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::MUL => {
                emit_binary(&format!("MUL{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::DIV => {
                emit_binary(&format!("DIV{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::DP2 => {
                emit_binary(&format!("DP2{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::DP3 => {
                emit_binary(&format!("DP3{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::DP4 => {
                emit_binary(&format!("DP4{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::MIN => {
                emit_binary(&format!("MIN{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::MAX => {
                emit_binary(&format!("MAX{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }

            // --- Float comparisons returning exact SM4/SM5 0xFFFFFFFF / 0x00000000 masks ---
            sm_opcode::LT => {
                emit_binary("FSLT", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::GE => {
                emit_binary("FSGE", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::EQ => {
                emit_binary("FSEQ", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::NE => {
                emit_binary("FSNE", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }

            // --- Binary integer & bitwise ops ---
            sm_opcode::IADD => {
                emit_binary("UADD", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::IMIN => {
                emit_binary("IMIN", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::IMAX => {
                emit_binary("IMAX", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::UMIN => {
                emit_binary("UMIN", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::UMAX => {
                emit_binary("UMAX", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::IEQ => {
                emit_binary("USEQ", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::INE => {
                emit_binary("USNE", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::ILT => {
                emit_binary("ISLT", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::IGE => {
                emit_binary("ISGE", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::ULT => {
                emit_binary("USLT", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::UGE => {
                emit_binary("USGE", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::AND => {
                emit_binary("AND", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::OR => {
                emit_binary("OR", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::XOR => {
                emit_binary("XOR", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::ISHL => {
                emit_binary("SHL", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::ISHR => {
                emit_binary("ISHR", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::USHR => {
                emit_binary("USHR", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }

            // --- 4-operand dual-destination integer multiply & divide ---
            sm_opcode::IMUL | sm_opcode::UMUL => {
                if let Some((dst_hi, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((dst_lo, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((src0, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src1, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                let sc0 = ctx.scratch0;
                                let sc1 = ctx.scratch1;
                                let s0 = src0.fmt_int_src(&mut ctx, &mut body, sc0);
                                let s1 = src1.fmt_int_src(&mut ctx, &mut body, sc1);
                                if !dst_hi.is_null() {
                                    let d = dst_hi.fmt_dst(&mut ctx, &mut body);
                                    let hi_op = if opcode == sm_opcode::IMUL {
                                        "IMUL_HI"
                                    } else {
                                        "UMUL_HI"
                                    };
                                    writeln!(&mut body, "  0: {hi_op} {d}, {s0}, {s1}").ok();
                                    emitted_ops += 1;
                                }
                                if !dst_lo.is_null() {
                                    let d = dst_lo.fmt_dst(&mut ctx, &mut body);
                                    writeln!(&mut body, "  0: UMUL {d}, {s0}, {s1}").ok();
                                    emitted_ops += 1;
                                }
                            } else {
                                // Legacy 3-operand fallback used by synthetic unit tests
                                let sc0 = ctx.scratch0;
                                let sc1 = ctx.scratch1;
                                let d = dst_hi.fmt_dst(&mut ctx, &mut body);
                                let s0 = dst_lo.fmt_int_src(&mut ctx, &mut body, sc0);
                                let s1 = src0.fmt_int_src(&mut ctx, &mut body, sc1);
                                writeln!(&mut body, "  0: UMUL {d}, {s0}, {s1}").ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }
            sm_opcode::UDIV => {
                if let Some((dst_q, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((dst_r, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((src0, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src1, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                let sc0 = ctx.scratch0;
                                let sc1 = ctx.scratch1;
                                let s0 = src0.fmt_int_src(&mut ctx, &mut body, sc0);
                                let s1 = src1.fmt_int_src(&mut ctx, &mut body, sc1);
                                if !dst_q.is_null() {
                                    let d = dst_q.fmt_dst(&mut ctx, &mut body);
                                    writeln!(&mut body, "  0: UDIV {d}, {s0}, {s1}").ok();
                                    emitted_ops += 1;
                                }
                                if !dst_r.is_null() {
                                    let d = dst_r.fmt_dst(&mut ctx, &mut body);
                                    writeln!(&mut body, "  0: UMOD {d}, {s0}, {s1}").ok();
                                    emitted_ops += 1;
                                }
                            } else {
                                let sc0 = ctx.scratch0;
                                let sc1 = ctx.scratch1;
                                let d = dst_q.fmt_dst(&mut ctx, &mut body);
                                let s0 = dst_r.fmt_int_src(&mut ctx, &mut body, sc0);
                                let s1 = src0.fmt_int_src(&mut ctx, &mut body, sc1);
                                writeln!(&mut body, "  0: UDIV {d}, {s0}, {s1}").ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }

            // --- Ternary / Quaternary ops ---
            sm_opcode::MAD => {
                emit_ternary(&format!("MAD{sat_suffix}"), inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::IMAD | sm_opcode::UMAD => {
                emit_ternary("UMAD", inst, op_idx, &mut ctx, &mut body, true);
                emitted_ops += 1;
            }
            sm_opcode::MOVC => {
                // TGSI `UCMP dst, cond, true_val, false_val` checks bitwise `cond != 0` (exact SM4/SM5!)
                emit_ternary("UCMP", inst, op_idx, &mut ctx, &mut body, false);
                emitted_ops += 1;
            }
            sm_opcode::UBFE | sm_opcode::IBFE => {
                // DXBC `ubfe`/`ibfe` operands are `(dst, width, offset, value)`.
                // Gallium TGSI `UBFE`/`IBFE` (`vrend_shader.c` `bitfieldExtract(srcs[0], srcs[1], srcs[2])`)
                // expects `(dst, value, offset, width)`.
                let tgsi_op = if opcode == sm_opcode::UBFE {
                    "UBFE"
                } else {
                    "IBFE"
                };
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((width, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((offset, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((val, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                if !dst.is_null() {
                                    let d = dst.fmt_dst(&mut ctx, &mut body);
                                    let s0 = ctx.scratch0;
                                    let s1 = ctx.scratch1;
                                    let s2 = ctx.scratch2;
                                    let v = val.fmt_int_src(&mut ctx, &mut body, s0);
                                    let off = offset.fmt_int_src(&mut ctx, &mut body, s1);
                                    let wid = width.fmt_int_src(&mut ctx, &mut body, s2);
                                    writeln!(&mut body, "  0: {tgsi_op} {d}, {v}, {off}, {wid}")
                                        .ok();
                                    emitted_ops += 1;
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::BFI => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((width, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((offset, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src2, n4)) = decode_operand(inst, n3, &mut ctx, true) {
                                if let Some((src3, _)) = decode_operand(inst, n4, &mut ctx, true) {
                                    if !dst.is_null() {
                                        let d = dst.fmt_dst(&mut ctx, &mut body);
                                        let s0 = ctx.scratch0;
                                        let s1 = ctx.scratch1;
                                        let s2 = ctx.scratch2;
                                        let s3 = src3.fmt_int_src(&mut ctx, &mut body, s0);
                                        let s2v = src2.fmt_int_src(&mut ctx, &mut body, s1);
                                        let off = offset.fmt_int_src(&mut ctx, &mut body, s2);
                                        let wid = width.fmt_int_src(&mut ctx, &mut body, s2);
                                        // TGSI BFI dst, base(src3), insert(src2), offset, bits(width)
                                        writeln!(
                                            &mut body,
                                            "  0: BFI {d}, {s3}, {s2v}, {off}, {wid}"
                                        )
                                        .ok();
                                        emitted_ops += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::SWAPC => {
                if let Some((dst0, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((dst1, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((cond, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src0, n4)) = decode_operand(inst, n3, &mut ctx, false) {
                                if let Some((src1, _)) = decode_operand(inst, n4, &mut ctx, false) {
                                    let c = cond.fmt_src(&mut ctx, &mut body);
                                    let a = src0.fmt_src(&mut ctx, &mut body);
                                    let b = src1.fmt_src(&mut ctx, &mut body);
                                    let s0 = ctx.scratch0;
                                    writeln!(&mut body, "  0: UCMP TEMP[{s0}], {c}, {b}, {a}")
                                        .ok();
                                    if !dst1.is_null() {
                                        let d1 = dst1.fmt_dst(&mut ctx, &mut body);
                                        writeln!(&mut body, "  0: UCMP {d1}, {c}, {a}, {b}").ok();
                                    }
                                    if !dst0.is_null() {
                                        let d0 = dst0.fmt_dst(&mut ctx, &mut body);
                                        writeln!(&mut body, "  0: MOV {d0}, TEMP[{s0}]").ok();
                                    }
                                    emitted_ops += 3;
                                }
                            }
                        }
                    }
                }
            }

            // --- Texture sampling, fetch & query (honoring DXBC resource operand swizzle!) ---
            sm_opcode::SAMPLE => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            if let Some((samp, _)) = decode_operand(inst, n3, &mut ctx, false) {
                                let res_slot = res.index.min(31);
                                ctx.record_sampler_pair(res_slot, samp.index);
                                let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let c = coord.fmt_src(&mut ctx, &mut body);
                                emit_tex_op_swizzled(
                                    &mut body,
                                    "TEX",
                                    &d,
                                    &c,
                                    res_slot,
                                    tgt,
                                    &res,
                                    ctx.scratch1,
                                    &mut emitted_ops,
                                );
                            }
                        }
                    }
                }
            }
            sm_opcode::SAMPLE_L | sm_opcode::SAMPLE_B => {
                let tgsi_op = if opcode == sm_opcode::SAMPLE_L {
                    "TXL"
                } else {
                    "TXB"
                };
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            if let Some((samp, n4)) = decode_operand(inst, n3, &mut ctx, false) {
                                let res_slot = res.index.min(31);
                                ctx.record_sampler_pair(res_slot, samp.index);
                                let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let c = coord.fmt_src(&mut ctx, &mut body);
                                if let Some((extra, _)) = decode_operand(inst, n4, &mut ctx, false)
                                {
                                    let e = extra.fmt_src(&mut ctx, &mut body);
                                    let s0 = ctx.scratch0;
                                    writeln!(&mut body, "  0: MOV TEMP[{s0}].xyz, {c}").ok();
                                    writeln!(&mut body, "  0: MOV TEMP[{s0}].w, {e}").ok();
                                    emitted_ops += 2;
                                    let coord_expr = format!("TEMP[{s0}]");
                                    emit_tex_op_swizzled(
                                        &mut body,
                                        tgsi_op,
                                        &d,
                                        &coord_expr,
                                        res_slot,
                                        tgt,
                                        &res,
                                        ctx.scratch1,
                                        &mut emitted_ops,
                                    );
                                } else {
                                    emit_tex_op_swizzled(
                                        &mut body,
                                        tgsi_op,
                                        &d,
                                        &c,
                                        res_slot,
                                        tgt,
                                        &res,
                                        ctx.scratch1,
                                        &mut emitted_ops,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::SAMPLE_C | sm_opcode::SAMPLE_C_LZ => {
                let tgsi_op = if opcode == sm_opcode::SAMPLE_C_LZ {
                    "TXL"
                } else {
                    "TEX"
                };
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            if let Some((samp, n4)) = decode_operand(inst, n3, &mut ctx, false) {
                                let res_slot = res.index.min(31);
                                ctx.record_sampler_pair(res_slot, samp.index);
                                let tgt = ctx.res_targets[res_slot as usize].shadow_tgsi_name();
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let c = coord.fmt_src(&mut ctx, &mut body);
                                let s0 = ctx.scratch0;
                                writeln!(&mut body, "  0: MOV TEMP[{s0}].xy, {c}").ok();
                                if let Some((refz, _)) = decode_operand(inst, n4, &mut ctx, false) {
                                    let r = refz.fmt_src(&mut ctx, &mut body);
                                    writeln!(&mut body, "  0: MOV TEMP[{s0}].z, {r}").ok();
                                }
                                let z = ctx.zero_imm();
                                writeln!(&mut body, "  0: MOV TEMP[{s0}].w, IMM[{z}].xxxx").ok();
                                emitted_ops += 3;
                                let coord_expr = format!("TEMP[{s0}]");
                                emit_tex_op_swizzled(
                                    &mut body,
                                    tgsi_op,
                                    &d,
                                    &coord_expr,
                                    res_slot,
                                    tgt,
                                    &res,
                                    ctx.scratch1,
                                    &mut emitted_ops,
                                );
                            }
                        }
                    }
                }
            }
            sm_opcode::SAMPLE_D => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            if let Some((samp, n4)) = decode_operand(inst, n3, &mut ctx, false) {
                                let res_slot = res.index.min(31);
                                ctx.record_sampler_pair(res_slot, samp.index);
                                let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let c = coord.fmt_src(&mut ctx, &mut body);
                                if let Some((ddx, n5)) = decode_operand(inst, n4, &mut ctx, false) {
                                    if let Some((ddy, _)) =
                                        decode_operand(inst, n5, &mut ctx, false)
                                    {
                                        let dx = ddx.fmt_src(&mut ctx, &mut body);
                                        let dy = ddy.fmt_src(&mut ctx, &mut body);
                                        let args = format!("{c}, {dx}, {dy}");
                                        emit_tex_op_swizzled(
                                            &mut body,
                                            "TXD",
                                            &d,
                                            &args,
                                            res_slot,
                                            tgt,
                                            &res,
                                            ctx.scratch1,
                                            &mut emitted_ops,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::GATHER4 | sm_opcode::GATHER4_C => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, false) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            if let Some((samp, _)) = decode_operand(inst, n3, &mut ctx, false) {
                                let res_slot = res.index.min(31);
                                ctx.record_sampler_pair(res_slot, samp.index);
                                let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let c = coord.fmt_src(&mut ctx, &mut body);
                                let comp = res.swizzle[0] as u32;
                                let comp_imm = ctx.add_imm_raw([comp, comp, comp, comp], true);
                                writeln!(
                                    &mut body,
                                    "  0: TG4 {d}, {c}, IMM[{comp_imm}].xxxx, SAMP[{res_slot}], {tgt}"
                                )
                                .ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }
            sm_opcode::LD => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((res, _)) = decode_operand(inst, n2, &mut ctx, false) {
                            let res_slot = res.index.min(31);
                            ctx.declared_samps |= 1u32 << res_slot;
                            ctx.declared_sviews |= 1u32 << res_slot;
                            let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                            let d = dst.fmt_dst(&mut ctx, &mut body);
                            let c = coord.fmt_src(&mut ctx, &mut body);
                            emit_tex_op_swizzled(
                                &mut body,
                                "TXF",
                                &d,
                                &c,
                                res_slot,
                                tgt,
                                &res,
                                ctx.scratch1,
                                &mut emitted_ops,
                            );
                        }
                    }
                }
            }
            sm_opcode::LD_MS => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((res, n3)) = decode_operand(inst, n2, &mut ctx, false) {
                            let res_slot = res.index.min(31);
                            ctx.declared_samps |= 1u32 << res_slot;
                            ctx.declared_sviews |= 1u32 << res_slot;
                            let tgt = match ctx.res_targets[res_slot as usize] {
                                ResTarget::Tex2dMsArray => "2D_ARRAY_MSAA",
                                _ => "2D_MSAA",
                            };
                            let d = dst.fmt_dst(&mut ctx, &mut body);
                            let c = coord.fmt_src(&mut ctx, &mut body);
                            let coord_arg = if let Some((samp_idx, _)) =
                                decode_operand(inst, n3, &mut ctx, true)
                            {
                                let s0 = ctx.scratch0;
                                let si = samp_idx.fmt_src(&mut ctx, &mut body);
                                writeln!(&mut body, "  0: MOV TEMP[{s0}].xyz, {c}").ok();
                                writeln!(&mut body, "  0: MOV TEMP[{s0}].w, {si}").ok();
                                emitted_ops += 2;
                                format!("TEMP[{s0}]")
                            } else {
                                c
                            };
                            emit_tex_op_swizzled(
                                &mut body,
                                "TXF",
                                &d,
                                &coord_arg,
                                res_slot,
                                tgt,
                                &res,
                                ctx.scratch1,
                                &mut emitted_ops,
                            );
                        }
                    }
                }
            }
            sm_opcode::RESINFO => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, false) {
                    if let Some((lod, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((res, _)) = decode_operand(inst, n2, &mut ctx, false) {
                            let res_slot = res.index.min(31);
                            ctx.declared_samps |= 1u32 << res_slot;
                            ctx.declared_sviews |= 1u32 << res_slot;
                            let tgt = ctx.res_targets[res_slot as usize].tgsi_name();
                            let d = dst.fmt_dst(&mut ctx, &mut body);
                            let l = lod.fmt_src(&mut ctx, &mut body);
                            writeln!(&mut body, "  0: TXQ {d}, {l}, SAMP[{res_slot}], {tgt}").ok();
                            emitted_ops += 1;
                        }
                    }
                }
            }

            // --- Raw / Structured / Typed UAV & TGSM buffer load, store & atomics ---
            sm_opcode::LD_RAW | sm_opcode::LD_UAV_TYPED => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((addr, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((src_buf, _)) = decode_operand(inst, n2, &mut ctx, true) {
                            if !dst.is_null() {
                                let d = dst.fmt_dst(&mut ctx, &mut body);
                                let s0 = ctx.scratch0;
                                let s1 = ctx.scratch1;
                                let a = addr.fmt_int_src(&mut ctx, &mut body, s1);
                                if src_buf.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
                                    ctx.has_shared_mem = true;
                                    let slot = (src_buf.index as usize).min(31);
                                    let base = ctx.tgsm_offsets[slot];
                                    if base != 0 {
                                        let base_imm = ctx.add_imm_raw([base, base, base, base], true);
                                        writeln!(&mut body, "  0: UADD TEMP[{s0}].x, {a}, IMM[{base_imm}].xxxx").ok();
                                        writeln!(&mut body, "  0: LOAD {d}, MEMORY[0], TEMP[{s0}].xxxx").ok();
                                        emitted_ops += 2;
                                    } else {
                                        writeln!(&mut body, "  0: LOAD {d}, MEMORY[0], {a}").ok();
                                        emitted_ops += 1;
                                    }
                                } else if src_buf.reg_type == sm_reg::UNORDERED_ACCESS_VIEW {
                                    let b = src_buf.index;
                                    writeln!(&mut body, "  0: LOAD {d}, BUFFER[{b}], {a}").ok();
                                    emitted_ops += 1;
                                } else {
                                    let slot = src_buf.index.min(31);
                                    ctx.declared_samps |= 1u32 << slot;
                                    ctx.declared_sviews |= 1u32 << slot;
                                    if opcode == sm_opcode::LD_RAW {
                                        // `ld_raw` address is in bytes while R32_UINT TBO `TXF` indexes dwords.
                                        let two_imm = ctx.add_imm_raw([2, 2, 2, 2], true);
                                        writeln!(&mut body, "  0: USHR TEMP[{s0}].x, {a}, IMM[{two_imm}].xxxx").ok();
                                        emit_buffer_dword_txf(&dst, slot, s0, &mut ctx, &mut body);
                                        emitted_ops += 2;
                                    } else {
                                        writeln!(&mut body, "  0: TXF {d}, {a}, SAMP[{slot}], BUFFER").ok();
                                        emitted_ops += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::LD_STRUCTURED => {
                // ld_structured dst, struct_idx, byte_offset, src_buf_or_uav_or_tgsm
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((idx_op, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((off_op, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src_buf, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                if !dst.is_null() {
                                    let s0 = ctx.scratch0;
                                    let s1 = ctx.scratch1;
                                    let s2 = ctx.scratch2;
                                    let s_idx = idx_op.fmt_int_src(&mut ctx, &mut body, s1);
                                    let s_off = off_op.fmt_int_src(&mut ctx, &mut body, s2);
                                    let slot = (src_buf.index as usize).min(31);
                                    let stride = match src_buf.reg_type {
                                        sm_reg::THREAD_GROUP_SHARED_MEMORY => ctx.tgsm_strides[slot],
                                        sm_reg::UNORDERED_ACCESS_VIEW => ctx.uav_strides[slot],
                                        _ => ctx.srv_strides[slot],
                                    };
                                    if stride > 1 {
                                        let st_imm = ctx.add_imm_raw([stride, stride, stride, stride], true);
                                        writeln!(&mut body, "  0: UMAD TEMP[{s0}].x, {s_idx}, IMM[{st_imm}].xxxx, {s_off}").ok();
                                    } else {
                                        writeln!(&mut body, "  0: UADD TEMP[{s0}].x, {s_idx}, {s_off}").ok();
                                    }
                                    if src_buf.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
                                        ctx.has_shared_mem = true;
                                        let base = ctx.tgsm_offsets[slot];
                                        if base != 0 {
                                            let base_imm = ctx.add_imm_raw([base, base, base, base], true);
                                            writeln!(&mut body, "  0: UADD TEMP[{s0}].x, TEMP[{s0}].xxxx, IMM[{base_imm}].xxxx").ok();
                                        }
                                        let d = dst.fmt_dst(&mut ctx, &mut body);
                                        writeln!(&mut body, "  0: LOAD {d}, MEMORY[0], TEMP[{s0}].xxxx").ok();
                                    } else if src_buf.reg_type == sm_reg::UNORDERED_ACCESS_VIEW {
                                        let d = dst.fmt_dst(&mut ctx, &mut body);
                                        let b = src_buf.index;
                                        writeln!(&mut body, "  0: LOAD {d}, BUFFER[{b}], TEMP[{s0}].xxxx").ok();
                                    } else {
                                        let srv_slot = src_buf.index.min(31);
                                        ctx.declared_samps |= 1u32 << srv_slot;
                                        ctx.declared_sviews |= 1u32 << srv_slot;
                                        let two_imm = ctx.add_imm_raw([2, 2, 2, 2], true);
                                        writeln!(&mut body, "  0: USHR TEMP[{s0}].x, TEMP[{s0}].xxxx, IMM[{two_imm}].xxxx").ok();
                                        emit_buffer_dword_txf(&dst, srv_slot, s0, &mut ctx, &mut body);
                                    }
                                    emitted_ops += 2;
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::STORE_RAW | sm_opcode::STORE_UAV_TYPED => {
                if let Some((dst_uav, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((addr, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((val, _)) = decode_operand(inst, n2, &mut ctx, true) {
                            let s0 = ctx.scratch0;
                            let s1 = ctx.scratch1;
                            let a = addr.fmt_int_src(&mut ctx, &mut body, s1);
                            let v = val.fmt_src(&mut ctx, &mut body);
                            let d = dst_uav.fmt_dst(&mut ctx, &mut body);
                            if dst_uav.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
                                ctx.has_shared_mem = true;
                                let slot = (dst_uav.index as usize).min(31);
                                let base = ctx.tgsm_offsets[slot];
                                if base != 0 {
                                    let base_imm = ctx.add_imm_raw([base, base, base, base], true);
                                    writeln!(&mut body, "  0: UADD TEMP[{s0}].x, {a}, IMM[{base_imm}].xxxx").ok();
                                    writeln!(&mut body, "  0: STORE {d}, TEMP[{s0}].xxxx, {v}").ok();
                                    emitted_ops += 2;
                                } else {
                                    writeln!(&mut body, "  0: STORE {d}, {a}, {v}").ok();
                                    emitted_ops += 1;
                                }
                            } else {
                                writeln!(&mut body, "  0: STORE {d}, {a}, {v}").ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }
            sm_opcode::STORE_STRUCTURED => {
                // store_structured dst_uav_or_tgsm, struct_idx, byte_offset, val
                if let Some((dst_uav, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((idx_op, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((off_op, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((val, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                let s0 = ctx.scratch0;
                                let s1 = ctx.scratch1;
                                let s2 = ctx.scratch2;
                                let s_idx = idx_op.fmt_int_src(&mut ctx, &mut body, s1);
                                let s_off = off_op.fmt_int_src(&mut ctx, &mut body, s2);
                                let slot = (dst_uav.index as usize).min(31);
                                let stride = if dst_uav.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
                                    ctx.has_shared_mem = true;
                                    ctx.tgsm_strides[slot]
                                } else {
                                    ctx.uav_strides[slot]
                                };
                                if stride > 1 {
                                    let st_imm = ctx.add_imm_raw([stride, stride, stride, stride], true);
                                    writeln!(&mut body, "  0: UMAD TEMP[{s0}].x, {s_idx}, IMM[{st_imm}].xxxx, {s_off}").ok();
                                } else {
                                    writeln!(&mut body, "  0: UADD TEMP[{s0}].x, {s_idx}, {s_off}").ok();
                                }
                                if dst_uav.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
                                    let base = ctx.tgsm_offsets[slot];
                                    if base != 0 {
                                        let base_imm = ctx.add_imm_raw([base, base, base, base], true);
                                        writeln!(&mut body, "  0: UADD TEMP[{s0}].x, TEMP[{s0}].xxxx, IMM[{base_imm}].xxxx").ok();
                                    }
                                }
                                let d = dst_uav.fmt_dst(&mut ctx, &mut body);
                                let v = val.fmt_src(&mut ctx, &mut body);
                                writeln!(&mut body, "  0: STORE {d}, TEMP[{s0}].xxxx, {v}").ok();
                                emitted_ops += 2;
                            }
                        }
                    }
                }
            }
            sm_opcode::ATOMIC_AND
            | sm_opcode::ATOMIC_OR
            | sm_opcode::ATOMIC_XOR
            | sm_opcode::ATOMIC_IADD
            | sm_opcode::ATOMIC_IMAX
            | sm_opcode::ATOMIC_IMIN
            | sm_opcode::ATOMIC_UMAX
            | sm_opcode::ATOMIC_UMIN
            | sm_opcode::ATOMIC_CMP_STORE => {
                // atomic_* dst_uav_or_tgsm, dst_addr, src0 [, src1]
                let tgsi_op = match opcode {
                    sm_opcode::ATOMIC_AND => "ATOMAND",
                    sm_opcode::ATOMIC_OR => "ATOMOR",
                    sm_opcode::ATOMIC_XOR => "ATOMXOR",
                    sm_opcode::ATOMIC_IADD => "ATOMUADD",
                    sm_opcode::ATOMIC_IMAX => "ATOMIMAX",
                    sm_opcode::ATOMIC_IMIN => "ATOMIMIN",
                    sm_opcode::ATOMIC_UMAX => "ATOMUMAX",
                    sm_opcode::ATOMIC_UMIN => "ATOMUMIN",
                    _ => "ATOMCAS",
                };
                if let Some((dst_mem, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((addr_op, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((src0_op, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            let s0 = ctx.scratch0;
                            let s1 = ctx.scratch1;
                            let s2 = ctx.scratch2;
                            let mem_ref = emit_atomic_addr(&dst_mem, &addr_op, s0, s1, &mut ctx, &mut body);
                            let v0 = src0_op.fmt_int_src(&mut ctx, &mut body, s1);
                            if opcode == sm_opcode::ATOMIC_CMP_STORE {
                                if let Some((src1_op, _)) = decode_operand(inst, n3, &mut ctx, true) {
                                    let v1 = src1_op.fmt_int_src(&mut ctx, &mut body, s2);
                                    writeln!(&mut body, "  0: {tgsi_op} TEMP[{s2}].x, {mem_ref}, TEMP[{s0}].xxxx, {v0}, {v1}").ok();
                                    emitted_ops += 2;
                                }
                            } else {
                                writeln!(&mut body, "  0: {tgsi_op} TEMP[{s2}].x, {mem_ref}, TEMP[{s0}].xxxx, {v0}").ok();
                                emitted_ops += 2;
                            }
                        }
                    }
                }
            }
            sm_opcode::IMM_ATOMIC_IADD
            | sm_opcode::IMM_ATOMIC_AND
            | sm_opcode::IMM_ATOMIC_OR
            | sm_opcode::IMM_ATOMIC_XOR
            | sm_opcode::IMM_ATOMIC_EXCH
            | sm_opcode::IMM_ATOMIC_IMAX
            | sm_opcode::IMM_ATOMIC_IMIN
            | sm_opcode::IMM_ATOMIC_UMAX
            | sm_opcode::IMM_ATOMIC_UMIN
            | sm_opcode::IMM_ATOMIC_CMP_EXCH => {
                // imm_atomic_* dst_orig, dst_uav_or_tgsm, dst_addr, src0 [, src1]
                let tgsi_op = match opcode {
                    sm_opcode::IMM_ATOMIC_IADD => "ATOMUADD",
                    sm_opcode::IMM_ATOMIC_AND => "ATOMAND",
                    sm_opcode::IMM_ATOMIC_OR => "ATOMOR",
                    sm_opcode::IMM_ATOMIC_XOR => "ATOMXOR",
                    sm_opcode::IMM_ATOMIC_EXCH => "ATOMXCHG",
                    sm_opcode::IMM_ATOMIC_IMAX => "ATOMIMAX",
                    sm_opcode::IMM_ATOMIC_IMIN => "ATOMIMIN",
                    sm_opcode::IMM_ATOMIC_UMAX => "ATOMUMAX",
                    sm_opcode::IMM_ATOMIC_UMIN => "ATOMUMIN",
                    _ => "ATOMCAS",
                };
                if let Some((orig_dst, n1)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    if let Some((dst_mem, n2)) = decode_operand(inst, n1, &mut ctx, true) {
                        if let Some((addr_op, n3)) = decode_operand(inst, n2, &mut ctx, true) {
                            if let Some((src0_op, n4)) = decode_operand(inst, n3, &mut ctx, true) {
                                let s0 = ctx.scratch0;
                                let s1 = ctx.scratch1;
                                let s2 = ctx.scratch2;
                                let mem_ref = emit_atomic_addr(&dst_mem, &addr_op, s0, s1, &mut ctx, &mut body);
                                let d = if orig_dst.is_null() {
                                    format!("TEMP[{s2}].x")
                                } else {
                                    orig_dst.fmt_dst(&mut ctx, &mut body)
                                };
                                let v0 = src0_op.fmt_int_src(&mut ctx, &mut body, s1);
                                if opcode == sm_opcode::IMM_ATOMIC_CMP_EXCH {
                                    if let Some((src1_op, _)) = decode_operand(inst, n4, &mut ctx, true) {
                                        let v1 = src1_op.fmt_int_src(&mut ctx, &mut body, s2);
                                        writeln!(&mut body, "  0: {tgsi_op} {d}, {mem_ref}, TEMP[{s0}].xxxx, {v0}, {v1}").ok();
                                        emitted_ops += 2;
                                    }
                                } else {
                                    writeln!(&mut body, "  0: {tgsi_op} {d}, {mem_ref}, TEMP[{s0}].xxxx, {v0}").ok();
                                    emitted_ops += 2;
                                }
                            }
                        }
                    }
                }
            }
            sm_opcode::SYNC => {
                // D3D11_SB_SYNC_FLAGS (bits 11..14 of op_tok):
                //   bit 11 = threads in group (`_t`), bit 12 = TGSM (`_g`),
                //   bit 13 = UAV group (`_ugroup`), bit 14 = UAV global (`_uglobal`).
                let sync_threads = (op_tok & (1 << 11)) != 0;
                let sync_tgsm = (op_tok & (1 << 12)) != 0;
                let sync_uav = (op_tok & ((1 << 13) | (1 << 14))) != 0;
                let mut membar_mask = 0u32;
                if sync_tgsm {
                    membar_mask |= 8; // TGSI_MEMBAR_SHARED
                }
                if sync_uav {
                    membar_mask |= 1 | 16; // TGSI_MEMBAR_SHADER_BUFFER | TGSI_MEMBAR_SHADER_IMAGE
                }
                if membar_mask != 0 {
                    let m_imm = ctx.add_imm_raw([membar_mask, membar_mask, membar_mask, membar_mask], true);
                    writeln!(&mut body, "  0: MEMBAR IMM[{m_imm}].xxxx").ok();
                    emitted_ops += 1;
                }
                if sync_threads {
                    writeln!(&mut body, "  0: BARRIER").ok();
                    emitted_ops += 1;
                }
            }

            // --- Control flow (honoring bit 18 TEST_ZERO vs TEST_NONZERO!) ---
            sm_opcode::DISCARD => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let c = cond.fmt_src(&mut ctx, &mut body);
                    if test_nz {
                        writeln!(&mut body, "  0: UIF {c}\n  0: KILL\n  0: ENDIF").ok();
                    } else {
                        writeln!(&mut body, "  0: UIF {c}\n  0: ELSE\n  0: KILL\n  0: ENDIF").ok();
                    }
                    emitted_ops += 3;
                }
            }
            sm_opcode::IF => {
                cf_depth += 1;
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let c = cond.fmt_src(&mut ctx, &mut body);
                    if test_nz {
                        writeln!(&mut body, "  0: UIF {c}").ok();
                        emitted_ops += 1;
                    } else {
                        let z = ctx.zero_imm();
                        let s0 = ctx.scratch0;
                        writeln!(&mut body, "  0: USEQ TEMP[{s0}].x, {c}, IMM[{z}].xxxx").ok();
                        writeln!(&mut body, "  0: UIF TEMP[{s0}].xxxx").ok();
                        emitted_ops += 2;
                    }
                }
            }
            sm_opcode::ELSE => {
                writeln!(&mut body, "  0: ELSE").ok();
                emitted_ops += 1;
            }
            sm_opcode::ENDIF => {
                cf_depth = cf_depth.saturating_sub(1);
                writeln!(&mut body, "  0: ENDIF").ok();
                emitted_ops += 1;
            }
            sm_opcode::LOOP => {
                cf_depth += 1;
                writeln!(&mut body, "  0: BGNLOOP").ok();
                emitted_ops += 1;
            }
            sm_opcode::ENDLOOP => {
                cf_depth = cf_depth.saturating_sub(1);
                writeln!(&mut body, "  0: ENDLOOP").ok();
                emitted_ops += 1;
            }
            sm_opcode::BREAK => {
                writeln!(&mut body, "  0: BRK").ok();
                emitted_ops += 1;
            }
            sm_opcode::BREAKC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let c = cond.fmt_src(&mut ctx, &mut body);
                    if test_nz {
                        writeln!(&mut body, "  0: UIF {c}\n  0: BRK\n  0: ENDIF").ok();
                    } else {
                        writeln!(&mut body, "  0: UIF {c}\n  0: ELSE\n  0: BRK\n  0: ENDIF").ok();
                    }
                    emitted_ops += 3;
                }
            }
            sm_opcode::CONTINUE => {
                writeln!(&mut body, "  0: CONT").ok();
                emitted_ops += 1;
            }
            sm_opcode::CONTINUEC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let c = cond.fmt_src(&mut ctx, &mut body);
                    if test_nz {
                        writeln!(&mut body, "  0: UIF {c}\n  0: CONT\n  0: ENDIF").ok();
                    } else {
                        writeln!(&mut body, "  0: UIF {c}\n  0: ELSE\n  0: CONT\n  0: ENDIF").ok();
                    }
                    emitted_ops += 3;
                }
            }
            sm_opcode::RETC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let c = cond.fmt_src(&mut ctx, &mut body);
                    if test_nz {
                        writeln!(&mut body, "  0: UIF {c}\n  0: RET\n  0: ENDIF").ok();
                    } else {
                        writeln!(&mut body, "  0: UIF {c}\n  0: ELSE\n  0: RET\n  0: ENDIF").ok();
                    }
                    emitted_ops += 3;
                }
            }
            sm_opcode::SWITCH => {
                // Upstream `virglrenderer`'s `vrend_shader.c` does not implement TGSI
                // `SWITCH`/`CASE`/`DEFAULT`/`ENDSWITCH` (silently dropping them while keeping
                // `BRK` -> `break;`, causing GLSL compile errors `break may only appear in a
                // loop or a switch`). Lower every `SWITCH` to a 1-iteration `BGNLOOP ... BRK;
                // ENDLOOP` with per-nesting selector (`.x`) and fallthrough/matched flag (`.y`).
                cf_depth += 1;
                let depth_idx = switch_stack.len() as u32;
                let sw_tmp = switch_base_temp + depth_idx.min(max_switch_depth.saturating_sub(1));
                if let Some((sel, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let s = sel.fmt_src(&mut ctx, &mut body);
                    let zero_imm = ctx.add_imm_raw([0, 0, 0, 0], true);
                    writeln!(&mut body, "  0: MOV TEMP[{sw_tmp}].x, {s}").ok();
                    writeln!(&mut body, "  0: MOV TEMP[{sw_tmp}].y, IMM[{zero_imm}].xxxx").ok();
                    writeln!(&mut body, "  0: BGNLOOP").ok();
                    emitted_ops += 3;
                }
                switch_stack.push((sw_tmp, false));
            }
            sm_opcode::CASE => {
                if let Some((val, _)) = decode_operand(inst, op_idx, &mut ctx, true) {
                    let v = val.fmt_src(&mut ctx, &mut body);
                    if let Some(&mut (sw_tmp, ref mut in_case)) = switch_stack.last_mut() {
                        if *in_case {
                            writeln!(&mut body, "  0: ENDIF").ok();
                            emitted_ops += 1;
                        }
                        let sc0 = ctx.scratch0;
                        writeln!(
                            &mut body,
                            "  0: USEQ TEMP[{sc0}].x, TEMP[{sw_tmp}].xxxx, {v}"
                        )
                        .ok();
                        writeln!(
                            &mut body,
                            "  0: OR TEMP[{sw_tmp}].y, TEMP[{sw_tmp}].yyyy, TEMP[{sc0}].xxxx"
                        )
                        .ok();
                        writeln!(&mut body, "  0: UIF TEMP[{sw_tmp}].yyyy").ok();
                        *in_case = true;
                        emitted_ops += 3;
                    }
                }
            }
            sm_opcode::DEFAULT => {
                if let Some(&mut (sw_tmp, ref mut in_case)) = switch_stack.last_mut() {
                    if *in_case {
                        writeln!(&mut body, "  0: ENDIF").ok();
                        emitted_ops += 1;
                    }
                    let ones_imm = ctx.add_imm_raw(
                        [0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF],
                        true,
                    );
                    writeln!(&mut body, "  0: MOV TEMP[{sw_tmp}].y, IMM[{ones_imm}].xxxx").ok();
                    writeln!(&mut body, "  0: UIF TEMP[{sw_tmp}].yyyy").ok();
                    *in_case = true;
                    emitted_ops += 2;
                }
            }
            sm_opcode::ENDSWITCH => {
                cf_depth = cf_depth.saturating_sub(1);
                if let Some((_, in_case)) = switch_stack.pop() {
                    if in_case {
                        writeln!(&mut body, "  0: ENDIF").ok();
                        emitted_ops += 1;
                    }
                    writeln!(&mut body, "  0: BRK\n  0: ENDLOOP").ok();
                    emitted_ops += 2;
                }
            }
            sm_opcode::RET => {
                if stage == PipeShaderType::TessCtrl {
                    if cf_depth > 0 {
                        writeln!(&mut body, "  0: RET").ok();
                    } else if in_fork_loop {
                        let one_imm = ctx.add_imm_raw([1, 1, 1, 1], true);
                        let ft = ctx.fork_inst_temp;
                        writeln!(
                            &mut body,
                            "  0: UADD TEMP[{ft}].x, TEMP[{ft}].xxxx, IMM[{one_imm}].xxxx\n  0: ENDLOOP"
                        )
                        .ok();
                        in_fork_loop = false;
                    }
                } else {
                    // Mid-shader `RET` (e.g., inside `IF`/`LOOP`/`SWITCH` or before remaining blocks)
                    // MUST emit TGSI `RET`, never `END` (which terminates `tgsi_text` parsing!).
                    if cf_depth > 0 || pos < limit {
                        writeln!(&mut body, "  0: RET").ok();
                    } else {
                        writeln!(&mut body, "  0: END").ok();
                    }
                }
                emitted_ops += 1;
            }
            _ => {}
        }
    }

    if stage == PipeShaderType::TessCtrl {
        if in_fork_loop {
            let one_imm = ctx.add_imm_raw([1, 1, 1, 1], true);
            let ft = ctx.fork_inst_temp;
            writeln!(
                &mut body,
                "  0: UADD TEMP[{ft}].x, TEMP[{ft}].xxxx, IMM[{one_imm}].xxxx\n  0: ENDLOOP"
            )
            .ok();
        }
        let mut tess_outer_out: Option<u32> = None;
        let mut tess_inner_out: Option<u32> = None;
        let mut patch_outs: Vec<(u32, u32)> = Vec::new();
        for &(reg_idx, target) in &ctx.pc_out_targets {
            let src_temp = ctx.pc_base_temp + reg_idx.min(ctx.pc_out_count.saturating_sub(1));
            match target {
                PcOutTarget::TessOuter(ch) => {
                    let out_idx = match tess_outer_out {
                        Some(idx) => idx,
                        None => {
                            let idx = ctx.max_out_idx.saturating_add(1);
                            ctx.max_out_idx = idx;
                            tess_outer_out = Some(idx);
                            writeln!(&mut io_decls, "DCL OUT[{idx}], TESSOUTER").ok();
                            idx
                        }
                    };
                    let comp = ['x', 'y', 'z', 'w'][(ch & 3) as usize];
                    writeln!(
                        &mut body,
                        "  0: MOV OUT[{out_idx}].{comp}, TEMP[{src_temp}].xxxx"
                    )
                    .ok();
                }
                PcOutTarget::TessInner(ch) => {
                    let out_idx = match tess_inner_out {
                        Some(idx) => idx,
                        None => {
                            let idx = ctx.max_out_idx.saturating_add(1);
                            ctx.max_out_idx = idx;
                            tess_inner_out = Some(idx);
                            writeln!(&mut io_decls, "DCL OUT[{idx}], TESSINNER").ok();
                            idx
                        }
                    };
                    let comp = ['x', 'y'][(ch & 1) as usize];
                    writeln!(
                        &mut body,
                        "  0: MOV OUT[{out_idx}].{comp}, TEMP[{src_temp}].xxxx"
                    )
                    .ok();
                }
                PcOutTarget::Patch(patch_id) => {
                    let out_idx = ctx.max_out_idx.saturating_add(1);
                    ctx.max_out_idx = out_idx;
                    patch_outs.push((out_idx, patch_id));
                    writeln!(&mut io_decls, "DCL OUT[{out_idx}], PATCH[{patch_id}]").ok();
                    writeln!(&mut body, "  0: MOV OUT[{out_idx}], TEMP[{src_temp}]").ok();
                }
            }
        }
        let _ = patch_outs;
        if in_fork_guard {
            writeln!(&mut body, "  0: ENDIF").ok();
        }
    }

    if !body.contains("END\n") {
        writeln!(&mut body, "  0: END").ok();
    }

    // If this compute shader reads `vThreadID` (global invocation ID) or
    // `vThreadIDInGroupFlattened` (local invocation index), initialize `TEMP[cs_sys_temp]`
    // once at shader entry from `SV[BLOCK_ID]` and `SV[THREAD_ID]`.
    let mut cs_prologue = String::new();
    if stage == PipeShaderType::Compute && (ctx.uses_global_tid || ctx.uses_flat_tid) {
        let [bx, by, bz] = ctx.cs_block_size;
        let tid_sv = ctx.alloc_sv("THREAD_ID");
        let sys_t = ctx.cs_sys_temp;
        if ctx.uses_global_tid {
            let bid_sv = ctx.alloc_sv("BLOCK_ID");
            let bs_imm = ctx.add_imm_raw([bx, by, bz, 0], true);
            writeln!(
                &mut cs_prologue,
                "  0: UMAD TEMP[{sys_t}].x, SV[{bid_sv}].xxxx, IMM[{bs_imm}].xxxx, SV[{tid_sv}].xxxx\n  0: UMAD TEMP[{sys_t}].y, SV[{bid_sv}].yyyy, IMM[{bs_imm}].yyyy, SV[{tid_sv}].yyyy\n  0: UMAD TEMP[{sys_t}].z, SV[{bid_sv}].zzzz, IMM[{bs_imm}].zzzz, SV[{tid_sv}].zzzz"
            )
            .ok();
        }
        if ctx.uses_flat_tid {
            let bx_imm = ctx.add_imm_raw([bx, bx, bx, bx], true);
            let bxy = bx.saturating_mul(by);
            let bxy_imm = ctx.add_imm_raw([bxy, bxy, bxy, bxy], true);
            writeln!(
                &mut cs_prologue,
                "  0: UMAD TEMP[{sys_t}].w, SV[{tid_sv}].yyyy, IMM[{bx_imm}].xxxx, SV[{tid_sv}].xxxx"
            )
            .ok();
            writeln!(
                &mut cs_prologue,
                "  0: UMAD TEMP[{sys_t}].w, SV[{tid_sv}].zzzz, IMM[{bxy_imm}].xxxx, TEMP[{sys_t}].wwww"
            )
            .ok();
        }
    }

    // Assemble complete declaration block in canonical TGSI order:
    //   Header + Properties -> IN/OUT/SV -> SAMP/SVIEW -> CONST -> TEMP/ARRAY -> ADDR -> IMM -> Body
    if ctx.num_clipdist_enabled > 0 {
        writeln!(
            &mut decls,
            "PROPERTY NUM_CLIPDIST_ENABLED {}",
            ctx.num_clipdist_enabled
        )
        .ok();
    }
    if ctx.num_culldist_enabled > 0 {
        writeln!(
            &mut decls,
            "PROPERTY NUM_CULLDIST_ENABLED {}",
            ctx.num_culldist_enabled
        )
        .ok();
    }
    decls.push_str(&io_decls);
    if ctx.has_shared_mem {
        writeln!(&mut decls, "DCL MEMORY[0], SHARED").ok();
    }
    if let Some(d_idx) = ctx.depth_out_idx {
        // In Gallium TGSI fragment shaders, `gl_FragDepth` uses semantic `POSITION` (`.z`).
        writeln!(&mut decls, "DCL OUT[{d_idx}], POSITION").ok();
    }
    if let Some(m_idx) = ctx.sample_mask_out_idx {
        writeln!(&mut decls, "DCL OUT[{m_idx}], SAMPLEMASK").ok();
    }
    for &(sv_idx, sem) in &ctx.sv_decls {
        writeln!(&mut decls, "DCL SV[{sv_idx}], {sem}").ok();
    }
    for slot in 0..32u32 {
        if (ctx.declared_samps & (1u32 << slot)) != 0 {
            writeln!(&mut decls, "DCL SAMP[{slot}]").ok();
        }
        if (ctx.declared_sviews & (1u32 << slot)) != 0 {
            let tgt = ctx.res_targets[slot as usize].tgsi_name();
            let ret = ctx.res_ret_types[slot as usize];
            writeln!(&mut decls, "DCL SVIEW[{slot}], {tgt}, {ret}").ok();
        }
    }
    for (d3d_slot, &count) in ctx.cb_sizes.iter().enumerate() {
        if count > 0 {
            // VirGL UBO slot = d3d_slot + 1 (CONST[1]..CONST[14])!
            let virgl_cb = d3d_slot + 1;
            writeln!(&mut decls, "DCL CONST[{virgl_cb}][0..{}]", count - 1).ok();
        }
    }

    // Declare scalar/vector TEMPs (r0..rN + scratch TEMPs + optional TCS fork loop temp)
    writeln!(&mut decls, "DCL TEMP[0..{}]", total_plain_temps - 1).ok();

    // Declare indexable TEMP arrays (`x0`, `x1`, ...)
    for (_, info) in &ctx.xtemps {
        writeln!(
            &mut decls,
            "DCL TEMP[{}..{}], ARRAY({})",
            info.base_temp,
            info.base_temp + info.len - 1,
            info.array_id
        )
        .ok();
    }

    // Declare TCS patch-constant TEMP array if present
    if ctx.pc_out_count > 0 {
        writeln!(
            &mut decls,
            "DCL TEMP[{}..{}], ARRAY({})",
            ctx.pc_base_temp,
            ctx.pc_base_temp + ctx.pc_out_count - 1,
            ctx.pc_array_id
        )
        .ok();
    }

    // Declare ICB array with the next sequential ArrayID (>= 1)
    if !ctx.icb_values.is_empty() {
        let icb_array_id = ctx.icb_array_id;
        writeln!(
            &mut decls,
            "DCL TEMP[{}..{}], ARRAY({icb_array_id})",
            ctx.icb_base_temp,
            ctx.icb_base_temp + (ctx.icb_values.len() as u32) - 1
        )
        .ok();
    }

    if ctx.use_addr {
        writeln!(&mut decls, "DCL ADDR[0]").ok();
    }

    for (idx, imm) in ctx.immediates.iter().enumerate() {
        match *imm {
            ImmEntry::Flt32(bits) => {
                let sanitize = |b: u32| -> f32 {
                    let f = f32::from_bits(b);
                    if f.is_finite() {
                        f
                    } else if f.is_sign_negative() {
                        -3.4028235e38
                    } else {
                        3.4028235e38
                    }
                };
                writeln!(
                    &mut decls,
                    "IMM[{idx}] FLT32 {{ {:.9e}, {:.9e}, {:.9e}, {:.9e} }}",
                    sanitize(bits[0]),
                    sanitize(bits[1]),
                    sanitize(bits[2]),
                    sanitize(bits[3]),
                )
                .ok();
            }
            ImmEntry::Uint32(bits) => {
                writeln!(
                    &mut decls,
                    "IMM[{idx}] UINT32 {{ {}, {}, {}, {} }}",
                    bits[0], bits[1], bits[2], bits[3],
                )
                .ok();
            }
        }
    }

    if !cs_prologue.is_empty() {
        decls.push_str(&cs_prologue);
    }
    decls.push_str(&body);

    // Compute a guaranteed-safe binary `struct tgsi_token` budget for `virglrenderer`'s
    // `vrend_shader_assign_tgsi` (`calloc(num_tokens + 10, sizeof(struct tgsi_token))`).
    // Each `DCL` takes up to 5 tokens, each `IMM` takes 5 tokens, and each instruction with
    // 2D `CONST[b][i]` / indirect `ADDR[0]` operands can take up to 12 tokens.
    let line_count = decls.lines().count() as u32;
    let safe_num_tokens = line_count.saturating_mul(12).saturating_add(64);

    Ok(TranslatedShader {
        stage,
        major_version: major,
        minor_version: minor,
        tgsi_text: decls,
        num_tokens: safe_num_tokens,
        sampler_pairs: ctx.sampler_pairs,
        clip_dist_mask: ctx.clip_dist_mask,
        req_local_mem: if ctx.has_shared_mem {
            ctx.req_local_mem.max(4)
        } else {
            0
        },
        cs_block_size: ctx.cs_block_size,
        cbv_bindings: ctx.cbv_bindings,
        srv_bindings: ctx.srv_bindings,
        sampler_bindings: ctx.sampler_bindings,
        uav_bindings: ctx.uav_bindings,
    })
}

/// Emits 1..4 `TXF` loads from an `R32_UINT` TBO (`SAMP[slot], BUFFER`) starting at dword index
/// `TEMP[addr_tmp].x`, populating each component enabled by `dst.mask`.
fn emit_buffer_dword_txf(
    dst: &DecodedOperand,
    slot: u32,
    addr_tmp: u32,
    ctx: &mut TranslateCtx,
    body: &mut String,
) {
    let eff_mask = if dst.mask == 0 { 0x0f } else { dst.mask & 0x0f };
    if eff_mask == 1 {
        let d = dst.fmt_dst(ctx, body);
        writeln!(
            body,
            "  0: TXF {d}, TEMP[{addr_tmp}].xxxx, SAMP[{slot}], BUFFER"
        )
        .ok();
        return;
    }
    let dst_base = dst.materialize_base(ctx, body);
    let one_imm = ctx.add_imm_raw([1, 1, 1, 1], true);
    let tmp_val = ctx.scratch2;
    const COMP_CH: [char; 4] = ['x', 'y', 'z', 'w'];
    let mut emitted_any = false;
    for comp in 0..4u32 {
        if (eff_mask & (1u8 << comp)) != 0 {
            if emitted_any {
                writeln!(
                    body,
                    "  0: UADD TEMP[{addr_tmp}].x, TEMP[{addr_tmp}].xxxx, IMM[{one_imm}].xxxx"
                )
                .ok();
            }
            writeln!(
                body,
                "  0: TXF TEMP[{tmp_val}].x, TEMP[{addr_tmp}].xxxx, SAMP[{slot}], BUFFER"
            )
            .ok();
            writeln!(
                body,
                "  0: MOV {dst_base}.{}, TEMP[{tmp_val}].xxxx",
                COMP_CH[comp as usize]
            )
            .ok();
            emitted_any = true;
        }
    }
}

/// Computes the byte address for `atomic_*` / `imm_atomic_*` on a UAV (`BUFFER[n]`) or TGSM
/// (`MEMORY[0]`) into `TEMP[addr_out_tmp].x` and returns the TGSI memory target name.
fn emit_atomic_addr(
    dst_mem: &DecodedOperand,
    addr_op: &DecodedOperand,
    addr_out_tmp: u32,
    scratch_tmp: u32,
    ctx: &mut TranslateCtx,
    body: &mut String,
) -> String {
    let slot = (dst_mem.index as usize).min(31);
    let (mem_ref, stride, tgsm_base) = if dst_mem.reg_type == sm_reg::THREAD_GROUP_SHARED_MEMORY {
        ctx.has_shared_mem = true;
        ("MEMORY[0]".to_string(), ctx.tgsm_strides[slot], ctx.tgsm_offsets[slot])
    } else {
        (format!("BUFFER[{}]", dst_mem.index), ctx.uav_strides[slot], 0u32)
    };
    let a = addr_op.fmt_src(ctx, body);
    if stride > 0 {
        // Structured atomic address packs `(struct_idx, byte_offset)` in `.xy`.
        writeln!(body, "  0: MOV TEMP[{scratch_tmp}], {a}").ok();
        if stride > 1 {
            let st_imm = ctx.add_imm_raw([stride, stride, stride, stride], true);
            writeln!(
                body,
                "  0: UMAD TEMP[{addr_out_tmp}].x, TEMP[{scratch_tmp}].xxxx, IMM[{st_imm}].xxxx, TEMP[{scratch_tmp}].yyyy"
            )
            .ok();
        } else {
            writeln!(
                body,
                "  0: UADD TEMP[{addr_out_tmp}].x, TEMP[{scratch_tmp}].xxxx, TEMP[{scratch_tmp}].yyyy"
            )
            .ok();
        }
    } else {
        writeln!(body, "  0: MOV TEMP[{addr_out_tmp}].x, {a}").ok();
    }
    if tgsm_base != 0 {
        let base_imm = ctx.add_imm_raw([tgsm_base, tgsm_base, tgsm_base, tgsm_base], true);
        writeln!(
            body,
            "  0: UADD TEMP[{addr_out_tmp}].x, TEMP[{addr_out_tmp}].xxxx, IMM[{base_imm}].xxxx"
        )
        .ok();
    }
    mem_ref
}

fn decode_index_dim(
    inst: &[u32],
    mut idx: usize,
    rep: u32,
    ctx: &mut TranslateCtx,
) -> Option<(u32, Option<RelIndex>, usize)> {
    // D3D10_SB_OPERAND_INDEX_REPRESENTATION:
    //   0 = IMM32, 1 = IMM64, 2 = RELATIVE, 3 = IMM32_PLUS_RELATIVE, 4 = IMM64_PLUS_RELATIVE
    match rep {
        0 => {
            if idx >= inst.len() {
                return None;
            }
            let v = inst[idx];
            Some((v, None, idx + 1))
        }
        1 => {
            if idx + 1 >= inst.len() {
                return None;
            }
            let v = inst[idx];
            Some((v, None, idx + 2))
        }
        2 => {
            let (rel_op, next_idx) = decode_operand(inst, idx, ctx, true)?;
            let mut dummy = String::new();
            let expr = rel_op.fmt_src(ctx, &mut dummy);
            Some((0, Some(RelIndex { reg_expr: expr }), next_idx))
        }
        3 => {
            if idx >= inst.len() {
                return None;
            }
            let base = inst[idx];
            idx += 1;
            let (rel_op, next_idx) = decode_operand(inst, idx, ctx, true)?;
            let mut dummy = String::new();
            let expr = rel_op.fmt_src(ctx, &mut dummy);
            Some((base, Some(RelIndex { reg_expr: expr }), next_idx))
        }
        4 => {
            if idx + 1 >= inst.len() {
                return None;
            }
            let base = inst[idx];
            idx += 2;
            let (rel_op, next_idx) = decode_operand(inst, idx, ctx, true)?;
            let mut dummy = String::new();
            let expr = rel_op.fmt_src(ctx, &mut dummy);
            Some((base, Some(RelIndex { reg_expr: expr }), next_idx))
        }
        _ => Some((0, None, idx)),
    }
}

fn decode_operand(
    inst: &[u32],
    mut idx: usize,
    ctx: &mut TranslateCtx,
    prefer_uint_imm: bool,
) -> Option<(DecodedOperand, usize)> {
    if idx >= inst.len() {
        return None;
    }
    let tok = inst[idx];
    idx += 1;

    let num_comp = tok & 0x3; // 0=0, 1=1, 2=4
    let sel_mode = (tok >> 2) & 0x3; // 0=mask, 1=swizzle, 2=select1
    let reg_type = (tok >> 12) & 0xff;
    let index_dim = (tok >> 20) & 0x3;
    let rep0 = (tok >> 22) & 0x7;
    let rep1 = (tok >> 25) & 0x7;
    let rep2 = (tok >> 28) & 0x7;
    let extended = (tok & (1 << 31)) != 0;

    let mut mask = 0x0fu8;
    let mut swizzle = [0u8, 1, 2, 3];
    let mut is_swizzle = false;

    if num_comp == 2 {
        match sel_mode {
            0 => {
                mask = ((tok >> 4) & 0x0f) as u8;
            }
            1 => {
                is_swizzle = true;
                swizzle = [
                    ((tok >> 4) & 0x3) as u8,
                    ((tok >> 6) & 0x3) as u8,
                    ((tok >> 8) & 0x3) as u8,
                    ((tok >> 10) & 0x3) as u8,
                ];
            }
            2 => {
                is_swizzle = true;
                let c = ((tok >> 4) & 0x3) as u8;
                swizzle = [c, c, c, c];
            }
            _ => {}
        }
    }

    let mut negate = false;
    let mut abs = false;
    if extended {
        while idx < inst.len() {
            let ext = inst[idx];
            idx += 1;
            let ext_type = ext & 0x3f;
            if ext_type == 1 {
                // D3D10_SB_EXTENDED_OPERAND_MODIFIER
                let mod_bits = (ext >> 6) & 0x3;
                negate = (mod_bits & 1) != 0;
                abs = (mod_bits & 2) != 0;
            }
            if (ext & (1 << 31)) == 0 {
                break;
            }
        }
    }

    if reg_type == sm_reg::IMMEDIATE32 {
        let vals = if num_comp == 2 && idx + 4 <= inst.len() {
            let v = [inst[idx], inst[idx + 1], inst[idx + 2], inst[idx + 3]];
            idx += 4;
            v
        } else if idx < inst.len() {
            let w = inst[idx];
            idx += 1;
            [w, w, w, w]
        } else {
            return None;
        };
        let imm_idx = ctx.add_imm_raw(vals, prefer_uint_imm);
        return Some((
            DecodedOperand {
                reg_type,
                index_dim: 0,
                index: imm_idx,
                secondary_index: 0,
                tertiary_index: 0,
                rel_dim0: None,
                rel_dim1: None,
                mask: 0x0f,
                swizzle: [0, 1, 2, 3],
                is_swizzle: false,
                negate,
                abs,
            },
            idx,
        ));
    }

    if reg_type == sm_reg::IMMEDIATE64 {
        let skip = if num_comp == 2 { 8 } else { 2 };
        idx = (idx + skip).min(inst.len());
        let z = ctx.zero_imm();
        return Some((
            DecodedOperand {
                reg_type: sm_reg::IMMEDIATE32,
                index_dim: 0,
                index: z,
                secondary_index: 0,
                tertiary_index: 0,
                rel_dim0: None,
                rel_dim1: None,
                mask: 0x0f,
                swizzle: [0, 1, 2, 3],
                is_swizzle: false,
                negate,
                abs,
            },
            idx,
        ));
    }

    let mut index = 0u32;
    let mut secondary_index = 0u32;
    let mut tertiary_index = 0u32;
    let mut rel_dim0 = None;
    let mut rel_dim1 = None;
    let mut rel_dim2 = None;

    if index_dim >= 1 {
        let (v, rel, next) = decode_index_dim(inst, idx, rep0, ctx)?;
        index = v;
        rel_dim0 = rel;
        idx = next;
    }
    if index_dim >= 2 {
        let (v, rel, next) = decode_index_dim(inst, idx, rep1, ctx)?;
        secondary_index = v;
        rel_dim1 = rel;
        idx = next;
    }
    if index_dim >= 3 {
        let (v, rel, next) = decode_index_dim(inst, idx, rep2, ctx)?;
        tertiary_index = v;
        rel_dim2 = rel;
        idx = next;
    }

    let mut out_dim = index_dim as u8;
    // Normalize SM 5.1 instruction operands (`CB[range][reg][elem]`, `T[range][reg]`,
    // `S[range][reg]`, `U[range][reg]`) to flat SM 5.0 TGSI slots so every instruction
    // emitter handles SM 5.1 and multi-space bindings uniformly.
    if ctx.is_sm51 && !ctx.in_decl {
        match reg_type {
            sm_reg::CONSTANT_BUFFER if out_dim >= 3 => {
                let slot = TranslateCtx::resolve_sm51_slot(
                    &ctx.sm51_cbv_ranges,
                    index,
                    secondary_index,
                    15,
                );
                index = slot;
                secondary_index = tertiary_index;
                tertiary_index = 0;
                rel_dim0 = None;
                rel_dim1 = rel_dim2;
                out_dim = 2;
            }
            sm_reg::RESOURCE if out_dim >= 2 => {
                index = TranslateCtx::resolve_sm51_slot(
                    &ctx.sm51_srv_ranges,
                    index,
                    secondary_index,
                    31,
                );
                secondary_index = 0;
                rel_dim0 = None;
                rel_dim1 = None;
                out_dim = 1;
            }
            sm_reg::SAMPLER if out_dim >= 2 => {
                index = TranslateCtx::resolve_sm51_slot(
                    &ctx.sm51_samp_ranges,
                    index,
                    secondary_index,
                    31,
                );
                secondary_index = 0;
                rel_dim0 = None;
                rel_dim1 = None;
                out_dim = 1;
            }
            sm_reg::UNORDERED_ACCESS_VIEW if out_dim >= 2 => {
                index = TranslateCtx::resolve_sm51_slot(
                    &ctx.sm51_uav_ranges,
                    index,
                    secondary_index,
                    31,
                );
                secondary_index = 0;
                rel_dim0 = None;
                rel_dim1 = None;
                out_dim = 1;
            }
            _ => {}
        }
    }

    Some((
        DecodedOperand {
            reg_type,
            index_dim: out_dim,
            index,
            secondary_index,
            tertiary_index,
            rel_dim0,
            rel_dim1,
            mask,
            swizzle,
            is_swizzle,
            negate,
            abs,
        },
        idx,
    ))
}

fn emit_tex_op_swizzled(
    body: &mut String,
    tgsi_op: &str,
    dst: &str,
    coord_args: &str,
    res_slot: u32,
    tgt: &str,
    res_op: &DecodedOperand,
    scratch: u32,
    emitted_ops: &mut u32,
) {
    // In SM4/SM5 DXBC, `sample r0.x, v1.xyxx, t1.wxyz, s0` applies the resource operand's swizzle
    // (`.wxyz` -> `.w` = alpha!) to the fetched texel. Gallium TGSI `TEX` ignores sampler swizzles,
    // so when `res_op.swizzle != [0, 1, 2, 3]`, sample into `TEMP[scratch]` then swizzle-MOV!
    if res_op.is_swizzle && res_op.swizzle != [0, 1, 2, 3] {
        const CH: [char; 4] = ['x', 'y', 'z', 'w'];
        let mut sw = String::with_capacity(4);
        for &c in &res_op.swizzle {
            sw.push(CH[(c & 3) as usize]);
        }
        writeln!(
            body,
            "  0: {tgsi_op} TEMP[{scratch}], {coord_args}, SAMP[{res_slot}], {tgt}"
        )
        .ok();
        writeln!(body, "  0: MOV {dst}, TEMP[{scratch}].{sw}").ok();
        *emitted_ops += 2;
    } else {
        writeln!(
            body,
            "  0: {tgsi_op} {dst}, {coord_args}, SAMP[{res_slot}], {tgt}"
        )
        .ok();
        *emitted_ops += 1;
    }
}

fn emit_unary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    ctx: &mut TranslateCtx,
    body: &mut String,
    prefer_uint: bool,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, ctx, prefer_uint) {
        if let Some((src0, _)) = decode_operand(inst, n1, ctx, prefer_uint) {
            if !dst.is_null() {
                let sc0 = ctx.scratch0;
                let d = dst.fmt_dst(ctx, body);
                let s0 = if prefer_uint {
                    src0.fmt_int_src(ctx, body, sc0)
                } else {
                    src0.fmt_src(ctx, body)
                };
                writeln!(body, "  0: {op_name} {d}, {s0}").ok();
            }
        }
    }
}

fn emit_binary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    ctx: &mut TranslateCtx,
    body: &mut String,
    prefer_uint: bool,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, ctx, prefer_uint) {
        if let Some((src0, n2)) = decode_operand(inst, n1, ctx, prefer_uint) {
            if let Some((src1, _)) = decode_operand(inst, n2, ctx, prefer_uint) {
                if !dst.is_null() {
                    let sc0 = ctx.scratch0;
                    let sc1 = ctx.scratch1;
                    let d = dst.fmt_dst(ctx, body);
                    let s0 = if prefer_uint {
                        src0.fmt_int_src(ctx, body, sc0)
                    } else {
                        src0.fmt_src(ctx, body)
                    };
                    let s1 = if prefer_uint {
                        src1.fmt_int_src(ctx, body, sc1)
                    } else {
                        src1.fmt_src(ctx, body)
                    };
                    writeln!(body, "  0: {op_name} {d}, {s0}, {s1}").ok();
                }
            }
        }
    }
}

fn emit_ternary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    ctx: &mut TranslateCtx,
    body: &mut String,
    prefer_uint: bool,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, ctx, prefer_uint) {
        if let Some((src0, n2)) = decode_operand(inst, n1, ctx, prefer_uint) {
            if let Some((src1, n3)) = decode_operand(inst, n2, ctx, prefer_uint) {
                if let Some((src2, _)) = decode_operand(inst, n3, ctx, prefer_uint) {
                    if !dst.is_null() {
                        let sc0 = ctx.scratch0;
                        let sc1 = ctx.scratch1;
                        let sc2 = ctx.scratch2;
                        let d = dst.fmt_dst(ctx, body);
                        let s0 = if prefer_uint {
                            src0.fmt_int_src(ctx, body, sc0)
                        } else {
                            src0.fmt_src(ctx, body)
                        };
                        let s1 = if prefer_uint {
                            src1.fmt_int_src(ctx, body, sc1)
                        } else {
                            src1.fmt_src(ctx, body)
                        };
                        let s2 = if prefer_uint {
                            src2.fmt_int_src(ctx, body, sc2)
                        } else {
                            src2.fmt_src(ctx, body)
                        };
                        writeln!(body, "  0: {op_name} {d}, {s0}, {s1}, {s2}").ok();
                    }
                }
            }
        }
    }
}

/// Helper for building valid binary DXBC containers around SM4/SM5 token streams (for tests & CLI tools).
pub fn wrap_sm_tokens_in_dxbc(sm_tokens: &[u32]) -> Vec<u8> {
    let chunk_payload_len = sm_tokens.len() * 4;
    let chunk_offset = 36u32; // 32-byte DXBC header + 1 chunk offset (4 bytes)
    let total_size = chunk_offset as usize + 8 + chunk_payload_len;

    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(b"DXBC");
    out.extend_from_slice(&[0u8; 16]); // MD5 checksum slot
    out.extend_from_slice(&1u32.to_le_bytes()); // version
    out.extend_from_slice(&(total_size as u32).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // chunk_count = 1
    out.extend_from_slice(&chunk_offset.to_le_bytes());
    out.extend_from_slice(b"SHDR");
    out.extend_from_slice(&(chunk_payload_len as u32).to_le_bytes());
    for &w in sm_tokens {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// Builds a sample SM4.0 passthrough Vertex Shader DXBC (`MOV o0, v0; MOV o1, v1; RET`).
pub fn build_sample_passthrough_vs_dxbc() -> Vec<u8> {
    let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
    let dst_reg = |reg_type: u32, mask: u32| -> u32 {
        2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
    };
    let src_reg = |reg_type: u32| -> u32 {
        // 4-comp, swizzle mode (1), xyzw (0xE4), 1D index
        2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
    };

    let mut toks = vec![
        ((PROG_VERTEX as u32) << 16) | (4 << 4),
        0, // patched length
        op(sm_opcode::DCL_INPUT, 3),
        dst_reg(sm_reg::INPUT, 0xf),
        0,
        op(sm_opcode::DCL_INPUT, 3),
        dst_reg(sm_reg::INPUT, 0xf),
        1,
        op(sm_opcode::DCL_OUTPUT_SIV, 4),
        dst_reg(sm_reg::OUTPUT, 0xf),
        0,
        1, // SV_Position
        op(sm_opcode::DCL_OUTPUT, 3),
        dst_reg(sm_reg::OUTPUT, 0xf),
        1,
        op(sm_opcode::MOV, 5),
        dst_reg(sm_reg::OUTPUT, 0xf),
        0,
        src_reg(sm_reg::INPUT),
        0,
        op(sm_opcode::MOV, 5),
        dst_reg(sm_reg::OUTPUT, 0xf),
        1,
        src_reg(sm_reg::INPUT),
        1,
        op(sm_opcode::RET, 1),
    ];
    toks[1] = toks.len() as u32;
    wrap_sm_tokens_in_dxbc(&toks)
}

/// Builds a sample SM4.0 Pixel Shader DXBC (`MOV o0, v1; RET`).
pub fn build_sample_color_ps_dxbc() -> Vec<u8> {
    let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
    let dst_reg = |reg_type: u32, mask: u32| -> u32 {
        2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
    };
    let src_reg = |reg_type: u32| -> u32 {
        2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
    };

    let mut toks = vec![
        ((PROG_PIXEL as u32) << 16) | (4 << 4),
        0,
        op(sm_opcode::DCL_INPUT_PS, 3),
        dst_reg(sm_reg::INPUT, 0xf),
        1,
        op(sm_opcode::DCL_OUTPUT, 3),
        dst_reg(sm_reg::OUTPUT, 0xf),
        0,
        op(sm_opcode::MOV, 5),
        dst_reg(sm_reg::OUTPUT, 0xf),
        0,
        src_reg(sm_reg::INPUT),
        1,
        op(sm_opcode::RET, 1),
    ];
    toks[1] = toks.len() as u32;
    wrap_sm_tokens_in_dxbc(&toks)
}

#[cfg(test)]
mod tess_and_coverage_tests {
    use super::*;

    #[test]
    fn translates_input_coverage_mask_to_samplemask_sv() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        // 0-dim scalar operand for vCoverage (sm_reg::INPUT_COVERAGE_MASK = 35)
        let cov_op = 1 | ((sm_reg::INPUT_COVERAGE_MASK & 0xff) << 12);
        let mut toks = vec![
            ((PROG_PIXEL as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_INPUT, 2),
            cov_op,
            op(sm_opcode::DCL_OUTPUT, 3),
            dst_reg(sm_reg::OUTPUT, 0x1),
            0,
            op(sm_opcode::MOV, 4),
            dst_reg(sm_reg::OUTPUT, 0x1),
            0,
            cov_op,
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let res = translate_dxbc_to_tgsi(&dxbc).expect("vCoverage PS must translate");
        assert!(res.tgsi_text.contains("DCL SV[0], SAMPLEMASK"), "{}", res.tgsi_text);
        assert!(res.tgsi_text.contains("UMUL TEMP["), "{}", res.tgsi_text);
        assert!(res.tgsi_text.contains("65535"), "{}", res.tgsi_text);
    }

    #[test]
    fn translates_sm5_hull_and_domain_shaders_with_tess_properties() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_1d = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let imm_f = |f: f32| -> [u32; 2] { [1 | ((sm_reg::IMMEDIATE32 & 0xff) << 12), f.to_bits()] };
        let inv_id = 1 | ((sm_reg::OUTPUT_CONTROL_POINT_ID & 0xff) << 12);
        let domain_op = 2 | (1 << 2) | (0xE4 << 4) | ((sm_reg::INPUT_DOMAIN_POINT & 0xff) << 12);

        // Minimal Hull Shader (5 control points, tri domain, fork phase writing TESSOUTER + TESSINNER)
        let mut hs = vec![
            ((PROG_HULL as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::HS_DECLS, 1),
            op(sm_opcode::DCL_OUTPUT_CONTROL_POINT_COUNT, 1) | (5 << 11),
            op(sm_opcode::DCL_TESS_DOMAIN, 1) | (2 << 11),
            op(sm_opcode::HS_CONTROL_POINT_PHASE, 1),
            op(sm_opcode::DCL_INPUT, 2),
            inv_id,
            op(sm_opcode::DCL_OUTPUT, 3),
            dst_1d(sm_reg::OUTPUT, 0x3),
            0,
            op(sm_opcode::RET, 1),
            op(sm_opcode::HS_FORK_PHASE, 1),
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_1d(sm_reg::OUTPUT, 0x1),
            0,
            sm_sv::FINAL_TRI_U_EQ_0_EDGE_TESSFACTOR,
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_1d(sm_reg::OUTPUT, 0x1),
            1,
            sm_sv::FINAL_TRI_INSIDE_TESSFACTOR,
            op(sm_opcode::MOV, 5),
            dst_1d(sm_reg::OUTPUT, 0x1),
            0,
            imm_f(4.0)[0],
            imm_f(4.0)[1],
            op(sm_opcode::MOV, 5),
            dst_1d(sm_reg::OUTPUT, 0x1),
            1,
            imm_f(2.0)[0],
            imm_f(2.0)[1],
            op(sm_opcode::RET, 1),
        ];
        hs[1] = hs.len() as u32;
        let hs_res = translate_dxbc_to_tgsi(&wrap_sm_tokens_in_dxbc(&hs)).expect("HS must translate");
        assert!(hs_res.tgsi_text.contains("TESS_CTRL\n"), "{}", hs_res.tgsi_text);
        assert!(hs_res.tgsi_text.contains("PROPERTY TCS_VERTICES_OUT 5"), "{}", hs_res.tgsi_text);
        assert!(hs_res.tgsi_text.contains("DCL OUT[][0], GENERIC[0]"), "{}", hs_res.tgsi_text);
        assert!(hs_res.tgsi_text.contains("TESSOUTER"), "{}", hs_res.tgsi_text);
        assert!(hs_res.tgsi_text.contains("TESSINNER"), "{}", hs_res.tgsi_text);
        assert!(hs_res.tgsi_text.contains("DCL SV[0], INVOCATIONID"), "{}", hs_res.tgsi_text);

        // Minimal Domain Shader (tri domain, reading vDomain -> TESSCOORD)
        let mut ds = vec![
            ((PROG_DOMAIN as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_TESS_DOMAIN, 1) | (2 << 11),
            op(sm_opcode::DCL_INPUT, 2),
            domain_op,
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_1d(sm_reg::OUTPUT, 0xf),
            0,
            sm_sv::POSITION,
            op(sm_opcode::MOV, 4),
            dst_1d(sm_reg::OUTPUT, 0xf),
            0,
            domain_op,
            op(sm_opcode::RET, 1),
        ];
        ds[1] = ds.len() as u32;
        let ds_res = translate_dxbc_to_tgsi(&wrap_sm_tokens_in_dxbc(&ds)).expect("DS must translate");
        assert!(ds_res.tgsi_text.contains("TESS_EVAL\n"), "{}", ds_res.tgsi_text);
        assert!(ds_res.tgsi_text.contains("PROPERTY TES_PRIM_MODE 4"), "{}", ds_res.tgsi_text);
        assert!(ds_res.tgsi_text.contains("DCL SV[0], TESSCOORD"), "{}", ds_res.tgsi_text);
        assert!(ds_res.tgsi_text.contains("MOV OUT[0], SV[0]"), "{}", ds_res.tgsi_text);
    }

    #[test]
    fn optional_live_dxbc_virgl_verification() {
        let Ok(dir) = std::env::var("VIOGPU_LIVE_DXBC_DIR") else {
            return;
        };
        let Some((transport, _)) = crate::transport::D3dkmtTransport::open_first_viogpu() else {
            return;
        };
        let mut dev = crate::d3d11_umd::UmdDevice::new(Box::new(transport))
            .expect("open live UmdDevice");
        let mut handles = Vec::new();
        for name in [
            "ell_vs_1.dxbc",
            "ell_hs.dxbc",
            "ell_ds.dxbc",
            "ell_ps_2.dxbc",
            "ell_vs_3.dxbc",
            "ell_ps_4.dxbc",
        ] {
            let path = format!("{dir}\\{name}");
            let bytes = std::fs::read(&path).expect("read captured dxbc");
            let tr = translate_dxbc_to_tgsi(&bytes).expect("translate captured dxbc");
            println!("=== {name} ===\n{}", tr.tgsi_text);
            let h = dev.create_shader_from_dxbc(&bytes).expect("create shader");
            assert_ne!(h, 0);
            handles.push(h);
        }
        // Actually bind and execute a 5-control-point PATCH draw (`VS + TCS + TES + FS`) to force
        // QEMU virglrenderer to compile & link all 4 GLSL stages via `glLinkProgram`!
        let cov_rt = dev
            .create_texture_2d(
                64,
                64,
                virtio_gpu_proto::format::DxgiFormat::R16Uint,
                virtio_gpu_proto::format::PipeBindFlags::RENDER_TARGET
                    | virtio_gpu_proto::format::PipeBindFlags::SAMPLER_VIEW,
            )
            .expect("create R16_UINT rt");
        let cov_rtv = dev.create_render_target_view(cov_rt, virtio_gpu_proto::format::DxgiFormat::R16Uint);
        let vb = dev
            .create_buffer(
                256,
                virtio_gpu_proto::format::PipeBindFlags::VERTEX_BUFFER,
                Some(&[0u8; 256]),
            )
            .expect("create vb");
        let cb = dev
            .create_buffer(
                4800,
                virtio_gpu_proto::format::PipeBindFlags::CONSTANT_BUFFER,
                Some(&[0u8; 4800]),
            )
            .expect("create cb");
        let il = dev.create_input_layout(&[
            virtio_gpu_proto::virgl::VirglVertexElement {
                src_offset: 0,
                instance_divisor: 0,
                vertex_buffer_index: 0,
                src_format: virtio_gpu_proto::format::PipeFormat::R32G32Float,
            },
            virtio_gpu_proto::virgl::VirglVertexElement {
                src_offset: 8,
                instance_divisor: 0,
                vertex_buffer_index: 0,
                src_format: virtio_gpu_proto::format::PipeFormat::R16G16Sint,
            },
        ]);
        dev.set_render_targets(&[cov_rtv], 0);
        dev.set_viewport(0.0, 0.0, 64.0, 64.0);
        dev.encoder.bind_object(virtio_gpu_proto::virgl::VirglObjectType::VertexElements, il);
        dev.set_vertex_buffers(&[virtio_gpu_proto::virgl::VirglVertexBuffer {
            stride: 12,
            offset: 0,
            res_handle: vb,
        }]);
        dev.encoder.set_uniform_buffer(PipeShaderType::Vertex, 1, 0, 4800, cb);
        dev.encoder.bind_shader(handles[0], PipeShaderType::Vertex);
        dev.encoder.bind_shader(handles[1], PipeShaderType::TessCtrl);
        dev.encoder.bind_shader(handles[2], PipeShaderType::TessEval);
        dev.encoder.bind_shader(handles[3], PipeShaderType::Fragment);
        dev.set_topology(37); // 5_CONTROL_POINT_PATCHLIST
        dev.draw(5, 0);
        dev.encoder.bind_shader(0, PipeShaderType::TessCtrl);
        dev.encoder.bind_shader(0, PipeShaderType::TessEval);
        dev.set_topology(4);
        dev.flush().expect("flush captured shaders + tess draw");
        // Verify context is STILL alive (ctx->in_error == false) by clearing a 16x16 RT to green!
        let rt = dev
            .create_texture_2d(
                16,
                16,
                virtio_gpu_proto::format::DxgiFormat::B8G8R8A8Unorm,
                virtio_gpu_proto::format::PipeBindFlags::RENDER_TARGET
                    | virtio_gpu_proto::format::PipeBindFlags::SAMPLER_VIEW,
            )
            .expect("create probe rt");
        let rtv = dev.create_render_target_view(rt, virtio_gpu_proto::format::DxgiFormat::B8G8R8A8Unorm);
        dev.set_render_targets(&[rtv], 0);
        dev.clear_render_target([0.0, 1.0, 0.0, 1.0]);
        dev.finish(2000).expect("finish probe");
        let mut buf = vec![0u8; 16 * 16 * 4];
        crate::transport::escape_transfer_from_host_3d(
            dev.transport.as_mut(),
            dev.ctx_id,
            rt,
            virtio_gpu_proto::gpu::VirtioGpuBox { x: 0, y: 0, z: 0, w: 16, h: 16, d: 1 },
            0,
            0,
            16 * 4,
            16 * 16 * 4,
            &mut buf,
        )
        .expect("readback probe");
        let px = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        println!("LIVE VIRGL CONTEXT PROBE PIXEL = 0x{px:08X} (expected 0xFF00FF00)");
        assert_eq!(px, 0xFF00FF00, "virglrenderer set ctx->in_error = true!");
    }

    #[test]
    fn lowers_dxbc_switch_case_break_to_virgl_bgnloop_uif() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_reg = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let imm32_1 = 1 | (sm_reg::IMMEDIATE32 << 12);

        let mut toks = vec![
            (0u32 << 16) | (5 << 4), // ps_5_0
            0,
            op(sm_opcode::DCL_TEMPS, 2),
            1,
            op(sm_opcode::DCL_INPUT_PS, 3),
            dst_reg(sm_reg::INPUT, 0xf),
            0,
            op(sm_opcode::DCL_OUTPUT, 3),
            dst_reg(sm_reg::OUTPUT, 0xf),
            0,
            op(sm_opcode::SWITCH, 3),
            src_reg(sm_reg::INPUT),
            0,
            op(sm_opcode::CASE, 3),
            imm32_1,
            1,
            op(sm_opcode::MOV, 5),
            dst_reg(sm_reg::OUTPUT, 0xf),
            0,
            src_reg(sm_reg::INPUT),
            0,
            op(sm_opcode::BREAK, 1),
            op(sm_opcode::DEFAULT, 1),
            op(sm_opcode::MOV, 5),
            dst_reg(sm_reg::OUTPUT, 0xf),
            0,
            src_reg(sm_reg::TEMP),
            0,
            op(sm_opcode::BREAK, 1),
            op(sm_opcode::ENDSWITCH, 1),
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate switch shader");
        assert!(!tr.tgsi_text.contains("SWITCH"), "raw SWITCH must be lowered");
        assert!(!tr.tgsi_text.contains("CASE "), "raw CASE must be lowered");
        assert!(tr.tgsi_text.contains("BGNLOOP"));
        assert!(tr.tgsi_text.contains("USEQ"));
        assert!(tr.tgsi_text.contains("UIF"));
        assert!(tr.tgsi_text.contains("BRK"));
        assert!(tr.tgsi_text.contains("ENDLOOP"));
    }

    #[test]
    fn emits_clipdist_property_and_accumulates_multi_scalar_clip_mask() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_reg = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };

        // Vertex shader declaring `o1.x` and `o1.y` in two separate `DCL_OUTPUT_SIV` tokens
        // (matching `fxc.exe` output for `SV_ClipDistance0` + `SV_ClipDistance1`).
        let mut toks = vec![
            ((PROG_VERTEX as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_INPUT, 3),
            dst_reg(sm_reg::INPUT, 0xf),
            0,
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_reg(sm_reg::OUTPUT, 0xf),
            0,
            sm_sv::POSITION,
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_reg(sm_reg::OUTPUT, 0x1), // o1.x
            1,
            sm_sv::CLIP_DISTANCE,
            op(sm_opcode::DCL_OUTPUT_SIV, 4),
            dst_reg(sm_reg::OUTPUT, 0x2), // o1.y
            1,
            sm_sv::CLIP_DISTANCE,
            op(sm_opcode::MOV, 5),
            dst_reg(sm_reg::OUTPUT, 0xf),
            0,
            src_reg(sm_reg::INPUT),
            0,
            op(sm_opcode::MOV, 5),
            dst_reg(sm_reg::OUTPUT, 0x3),
            1,
            src_reg(sm_reg::INPUT),
            0,
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate clipdist VS");
        assert_eq!(tr.clip_dist_mask, 0x03, "expected planes 0 and 1 enabled");
        assert!(
            tr.tgsi_text.contains("PROPERTY NUM_CLIPDIST_ENABLED 2"),
            "{}",
            tr.tgsi_text
        );
        assert_eq!(
            tr.tgsi_text.matches("DCL OUT[1], CLIPDIST[0]").count(),
            1,
            "{}",
            tr.tgsi_text
        );
    }

    #[test]
    fn compute_tgsm_structured_atomics_and_sync_emit_valid_memory_shared_tgsi() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_reg = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_0d = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12)
        };
        let imm_u32 = |v: u32| -> [u32; 2] {
            [1 | ((sm_reg::IMMEDIATE32 & 0xff) << 12), v]
        };

        let i0 = imm_u32(0);
        let i1 = imm_u32(1);
        let mut toks = vec![
            ((PROG_COMPUTE as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_TEMPS, 2),
            2,
            op(sm_opcode::DCL_THREAD_GROUP, 4),
            1,
            64,
            1,
            op(sm_opcode::DCL_UAV_STRUCTURED, 4),
            dst_reg(sm_reg::UNORDERED_ACCESS_VIEW, 0xf),
            0,
            12, // stride = 12
            op(sm_opcode::DCL_TGSM_STRUCTURED, 5),
            dst_reg(sm_reg::THREAD_GROUP_SHARED_MEMORY, 0xf),
            0,
            4,  // stride = 4
            64, // count = 64 -> 256 bytes
            // mov r0.x, vThreadIDInGroupFlattened
            op(sm_opcode::MOV, 4),
            dst_reg(sm_reg::TEMP, 0x1),
            0,
            src_0d(sm_reg::INPUT_THREAD_ID_IN_GROUP_FLATTENED),
            // store_structured g0.x, r0.x, l(0), l(1)
            op(sm_opcode::STORE_STRUCTURED, 9),
            dst_reg(sm_reg::THREAD_GROUP_SHARED_MEMORY, 0x1),
            0,
            src_reg(sm_reg::TEMP),
            0,
            i0[0],
            i0[1],
            i1[0],
            i1[1],
            // sync_g_t (bit 11 = threads, bit 12 = tgsm)
            op(sm_opcode::SYNC, 1) | (1 << 11) | (1 << 12),
            // atomic_iadd g0, r0.xyxx, l(1)
            op(sm_opcode::ATOMIC_IADD, 7),
            dst_reg(sm_reg::THREAD_GROUP_SHARED_MEMORY, 0xf),
            0,
            src_reg(sm_reg::TEMP),
            0,
            i1[0],
            i1[1],
            // ld_structured r1.x, r0.x, l(0), g0.xxxx
            op(sm_opcode::LD_STRUCTURED, 9),
            dst_reg(sm_reg::TEMP, 0x1),
            1,
            src_reg(sm_reg::TEMP),
            0,
            i0[0],
            i0[1],
            src_reg(sm_reg::THREAD_GROUP_SHARED_MEMORY),
            0,
            // store_structured u0.x, r0.x, l(0), r1.x
            op(sm_opcode::STORE_STRUCTURED, 9),
            dst_reg(sm_reg::UNORDERED_ACCESS_VIEW, 0x1),
            0,
            src_reg(sm_reg::TEMP),
            0,
            i0[0],
            i0[1],
            src_reg(sm_reg::TEMP),
            1,
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate compute TGSM shader");

        assert_eq!(tr.req_local_mem, 256);
        assert_eq!(tr.cs_block_size, [1, 64, 1]);
        assert!(tr.tgsi_text.contains("DCL MEMORY[0], SHARED"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("STORE MEMORY[0].x"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("LOAD TEMP[1].x, MEMORY[0]"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("ATOMUADD "), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("MEMBAR "), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("BARRIER\n"), "{}", tr.tgsi_text);
        assert!(
            !tr.tgsi_text.contains("STORE TEMP["),
            "TGSM store must target MEMORY[0], not TEMP:\n{}",
            tr.tgsi_text
        );
    }

    #[test]
    fn ubfe_and_ibfe_reverse_dxbc_operand_order_for_tgsi() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_reg = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };

        // ubfe r0, r1(width), r2(offset), r3(value) -> TGSI: UBFE TEMP[0], TEMP[3], TEMP[2], TEMP[1]
        let mut toks = vec![
            ((PROG_PIXEL as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_TEMPS, 2),
            4,
            op(sm_opcode::UBFE, 9),
            dst_reg(sm_reg::TEMP, 0xf),
            0,
            src_reg(sm_reg::TEMP),
            1, // width
            src_reg(sm_reg::TEMP),
            2, // offset
            src_reg(sm_reg::TEMP),
            3, // value
            op(sm_opcode::IBFE, 9),
            dst_reg(sm_reg::TEMP, 0xf),
            0,
            src_reg(sm_reg::TEMP),
            1,
            src_reg(sm_reg::TEMP),
            2,
            src_reg(sm_reg::TEMP),
            3,
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate UBFE/IBFE");
        assert!(
            tr.tgsi_text.contains("UBFE TEMP[0], TEMP[3], TEMP[2], TEMP[1]"),
            "{}",
            tr.tgsi_text
        );
        assert!(
            tr.tgsi_text.contains("IBFE TEMP[0], TEMP[3], TEMP[2], TEMP[1]"),
            "{}",
            tr.tgsi_text
        );
    }

    #[test]
    fn ld_ms_packs_fourth_sample_index_operand_into_w_and_handles_msaa_array() {
        let op = |code: u32, len: u32| -> u32 { (code & 0x7ff) | ((len & 0x7f) << 24) };
        let dcl_res = |dim: u32, len: u32| -> u32 {
            (sm_opcode::DCL_RESOURCE & 0x7ff) | ((dim & 0x1f) << 11) | ((len & 0x7f) << 24)
        };
        let dst_reg = |reg_type: u32, mask: u32| -> u32 {
            2 | (0 << 2) | ((mask & 0xf) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_reg = |reg_type: u32| -> u32 {
            2 | (1 << 2) | (0xE4 << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };
        let src_sel1 = |reg_type: u32, ch: u32| -> u32 {
            2 | (2 << 2) | ((ch & 3) << 4) | ((reg_type & 0xff) << 12) | (1 << 20)
        };

        // dcl_resource_texture2dmsarray t0 (dim=9), ldms r0, r1, t0, r2.y
        let mut toks = vec![
            ((PROG_PIXEL as u32) << 16) | (5 << 4),
            0,
            op(sm_opcode::DCL_TEMPS, 2),
            3,
            dcl_res(9, 4),
            src_reg(sm_reg::RESOURCE),
            0,
            0x5555, // FLOAT4 return type
            op(sm_opcode::LD_MS, 9),
            dst_reg(sm_reg::TEMP, 0xf),
            0,
            src_reg(sm_reg::TEMP),
            1, // coord
            src_reg(sm_reg::RESOURCE),
            0, // t0
            src_sel1(sm_reg::TEMP, 1),
            2, // sample_idx = r2.y
            op(sm_opcode::RET, 1),
        ];
        toks[1] = toks.len() as u32;
        let dxbc = wrap_sm_tokens_in_dxbc(&toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate LD_MS");
        assert!(
            tr.tgsi_text.contains("DCL SVIEW[0], 2D_ARRAY_MSAA"),
            "{}",
            tr.tgsi_text
        );
        assert!(
            tr.tgsi_text.contains("MOV TEMP[3].xyz, TEMP[1]")
                && tr.tgsi_text.contains("MOV TEMP[3].w, TEMP[2].yyyy")
                && tr.tgsi_text.contains("TXF TEMP[0], TEMP[3], SAMP[0], 2D_ARRAY_MSAA"),
            "{}",
            tr.tgsi_text
        );
    }

    #[test]
    fn translates_sm51_multi_space_cbv_srv_sampler_and_uav_without_slot_collision() {
        // Real Microsoft d3dcompiler_47 `ps_5_1` SHEX token stream:
        //   CB0[0:0][1] space=0, CB1[0:0][1] space=1, S0[0:0] space=0,
        //   T0[0:0] space=0, T1[1:1] space=2, sample + mad + add + ret.
        let ps51_toks: [u32; 88] = [
            0x0000_0051, 88, 0x0100_086a,
            0x0700_0059, 0x0030_8e46, 0, 0, 0, 1, 0, // dcl_constantbuffer CB0[0:0][1], space=0
            0x0700_0059, 0x0030_8e46, 1, 0, 0, 1, 1, // dcl_constantbuffer CB1[0:0][1], space=1
            0x0600_005a, 0x0030_6e46, 0, 0, 0, 0,    // dcl_sampler S0[0:0], space=0
            0x0700_1858, 0x0030_7e46, 0, 0, 0, 0x5555, 0, // dcl_resource_texture2d T0[0:0], space=0
            0x0700_1858, 0x0030_7e46, 1, 1, 1, 0x5555, 2, // dcl_resource_texture2d T1[1:1], space=2
            0x0300_1062, 0x0010_1032, 0, // dcl_input_ps linear v0.xy
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0200_0068, 2,              // dcl_temps 2
            0x0b00_0045, 0x0010_00f2, 0, 0x0010_1046, 0, 0x0020_7e46, 0, 0, 0x0020_6000, 0, 0,
            0x0b00_0045, 0x0010_00f2, 1, 0x0010_1046, 0, 0x0020_7e46, 1, 1, 0x0020_6000, 0, 0,
            0x0b00_0032, 0x0010_00f2, 0, 0x0010_0e46, 0, 0x0030_8e46, 0, 0, 0, 0x0010_0e46, 1,
            0x0900_0000, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0030_8e46, 1, 0, 0,
            0x0100_003e, // ret
        ];
        let dxbc = wrap_sm_tokens_in_dxbc(&ps51_toks);
        let tr = translate_dxbc_to_tgsi(&dxbc).expect("translate ps_5_1");
        assert_eq!(tr.major_version, 5);
        assert_eq!(tr.minor_version, 1);
        // Space 0 b0 -> D3D slot 0 -> VirGL CONST[1]; space 1 b0 -> D3D slot 1 -> VirGL CONST[2] (no collision!).
        assert!(tr.cbv_bindings.contains(&(0, 0, 0)), "{:?}", tr.cbv_bindings);
        assert!(tr.cbv_bindings.contains(&(1, 0, 1)), "{:?}", tr.cbv_bindings);
        assert!(tr.srv_bindings.contains(&(0, 0, 0)), "{:?}", tr.srv_bindings);
        assert!(tr.srv_bindings.contains(&(2, 1, 1)), "{:?}", tr.srv_bindings);
        assert!(tr.sampler_bindings.contains(&(0, 0, 0)), "{:?}", tr.sampler_bindings);
        assert!(tr.tgsi_text.contains("CONST[1][0]"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("CONST[2][0]"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("SAMP[0], 2D"), "{}", tr.tgsi_text);
        assert!(tr.tgsi_text.contains("SAMP[1], 2D"), "{}", tr.tgsi_text);
    }
}
