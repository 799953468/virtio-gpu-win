//! Direct3D 9 Shader Model 1.x / 2.0 / 3.0 bytecode to Gallium TGSI translator
//! and Fixed-Function Pipeline (FFP) TGSI shader synthesizer.
//!
//! Varying layout between VS and PS uses VirGL `GENERIC[slot]` consistently so
//! OpenGL core profile / `virglrenderer` never hits legacy varying clamping or
//! semantic-mismatch bugs:
//! - `COLOR0` (`oD0` / `v0`) -> `GENERIC[0]`
//! - `COLOR1` (`oD1` / `v1`) -> `GENERIC[1]`
//! - `TEXCOORD0..7` (`oT0..7` / `t0..7`) -> `GENERIC[2..9]`
//! - Extra SM 3.0 varyings -> `GENERIC[10..15]`
//!
//! Constant buffer 0 (`CONST[0][i]`) layout:
//! - `0..255`: float constants (`c0..c255`)
//! - `256..271`: integer constants (`i0..i15`, converted to float4) or FFP matrices/viewport
//! - `272..287`: boolean constants (`b0..b15`, 0.0 / 1.0 in `.x`)

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use wddm_sys::d3d9_umd::{
    D3DDECLUSAGE_COLOR, D3DDECLUSAGE_NORMAL, D3DDECLUSAGE_POSITION, D3DDECLUSAGE_POSITIONT,
    D3DDECLUSAGE_TEXCOORD,
};

// D3D9 bytecode opcodes (`d3d9types.h`)
const D3DSIO_NOP: u32 = 0;
const D3DSIO_MOV: u32 = 1;
const D3DSIO_ADD: u32 = 2;
const D3DSIO_SUB: u32 = 3;
const D3DSIO_MAD: u32 = 4;
const D3DSIO_MUL: u32 = 5;
const D3DSIO_RCP: u32 = 6;
const D3DSIO_RSQ: u32 = 7;
const D3DSIO_DP3: u32 = 8;
const D3DSIO_DP4: u32 = 9;
const D3DSIO_MIN: u32 = 10;
const D3DSIO_MAX: u32 = 11;
const D3DSIO_SLT: u32 = 12;
const D3DSIO_SGE: u32 = 13;
const D3DSIO_EXP: u32 = 14;
const D3DSIO_LOG: u32 = 15;
const D3DSIO_LIT: u32 = 16;
const D3DSIO_DST: u32 = 17;
const D3DSIO_LRP: u32 = 18;
const D3DSIO_FRC: u32 = 19;
const D3DSIO_M4X4: u32 = 20;
const D3DSIO_M4X3: u32 = 21;
const D3DSIO_M3X4: u32 = 22;
const D3DSIO_M3X3: u32 = 23;
const D3DSIO_M3X2: u32 = 24;
const D3DSIO_LOOP: u32 = 27;
const D3DSIO_RET: u32 = 28;
const D3DSIO_ENDLOOP: u32 = 29;
const D3DSIO_DCL: u32 = 31;
const D3DSIO_POW: u32 = 32;
const D3DSIO_CRS: u32 = 33;
const D3DSIO_SGN: u32 = 34;
const D3DSIO_ABS: u32 = 35;
const D3DSIO_NRM: u32 = 36;
const D3DSIO_SINCOS: u32 = 37;
const D3DSIO_REP: u32 = 38;
const D3DSIO_ENDREP: u32 = 39;
const D3DSIO_IF: u32 = 40;
const D3DSIO_IFC: u32 = 41;
const D3DSIO_ELSE: u32 = 42;
const D3DSIO_ENDIF: u32 = 43;
const D3DSIO_BREAK: u32 = 44;
const D3DSIO_BREAKC: u32 = 45;
const D3DSIO_MOVA: u32 = 46;
const D3DSIO_DEFB: u32 = 47;
const D3DSIO_DEFI: u32 = 48;
const D3DSIO_TEXCOORD: u32 = 64;
const D3DSIO_TEXKILL: u32 = 65;
const D3DSIO_TEX: u32 = 66;
const D3DSIO_BEM: u32 = 67;
const D3DSIO_DP2ADD: u32 = 89;
const D3DSIO_DSX: u32 = 90;
const D3DSIO_DSY: u32 = 91;
const D3DSIO_TEXLDD: u32 = 93;
const D3DSIO_SETP: u32 = 94;
const D3DSIO_TEXLDL: u32 = 95;
const D3DSIO_EXPP: u32 = 49;
const D3DSIO_LOGP: u32 = 50;
const D3DSIO_CND: u32 = 80;
const D3DSIO_DEF: u32 = 81;
const D3DSIO_CMP: u32 = 88;
const D3DSIO_COMMENT: u32 = 0xFFFE;
const D3DSIO_END: u32 = 0xFFFF;

// D3D9 register types
const D3DSPR_TEMP: u32 = 0;
const D3DSPR_INPUT: u32 = 1;
const D3DSPR_CONST: u32 = 2;
const D3DSPR_ADDR_OR_TEXTURE: u32 = 3;
const D3DSPR_RASTOUT: u32 = 4;
const D3DSPR_ATTROUT: u32 = 5;
const D3DSPR_OUTPUT: u32 = 6;
const D3DSPR_CONSTINT: u32 = 7;
const D3DSPR_COLOROUT: u32 = 8;
const D3DSPR_DEPTHOUT: u32 = 9;
const D3DSPR_SAMPLER: u32 = 10;
const D3DSPR_CONST2: u32 = 11;
const D3DSPR_CONST3: u32 = 12;
const D3DSPR_CONST4: u32 = 13;
const D3DSPR_CONSTBOOL: u32 = 14;
const D3DSPR_LOOP: u32 = 15;
const D3DSPR_MISCTYPE: u32 = 17;

// D3D9 texture stage ops (`D3DTEXTUREOP`)
pub const D3DTOP_DISABLE: u32 = 1;
pub const D3DTOP_SELECTARG1: u32 = 2;
pub const D3DTOP_SELECTARG2: u32 = 3;
pub const D3DTOP_MODULATE: u32 = 4;
pub const D3DTOP_MODULATE2X: u32 = 5;
pub const D3DTOP_MODULATE4X: u32 = 6;
pub const D3DTOP_ADD: u32 = 7;
pub const D3DTOP_ADDSIGNED: u32 = 8;
pub const D3DTOP_ADDSIGNED2X: u32 = 9;
pub const D3DTOP_SUBTRACT: u32 = 10;
pub const D3DTOP_BLENDDIFFUSEALPHA: u32 = 12;
pub const D3DTOP_BLENDTEXTUREALPHA: u32 = 13;
pub const D3DTOP_BLENDFACTORALPHA: u32 = 14;
pub const D3DTOP_BLENDCURRENTALPHA: u32 = 16;

// D3D9 texture argument selectors (`D3DTA_*`)
pub const D3DTA_SELECTMASK: u32 = 0x0000_000F;
pub const D3DTA_DIFFUSE: u32 = 0x0000_0000;
pub const D3DTA_CURRENT: u32 = 0x0000_0001;
pub const D3DTA_TEXTURE: u32 = 0x0000_0002;
pub const D3DTA_TFACTOR: u32 = 0x0000_0003;
pub const D3DTA_SPECULAR: u32 = 0x0000_0004;
pub const D3DTA_COMPLEMENT: u32 = 0x0000_0010;
pub const D3DTA_ALPHAREPLICATE: u32 = 0x0000_0020;

/// Mapped input attribute expected by a translated DX9 vertex shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dx9InputMapping {
    pub reg_index: u32,
    pub usage: u8,
    pub usage_index: u8,
}

/// Translation result for a DX9 vertex or pixel shader.
#[derive(Debug, Clone)]
pub struct TranslatedDx9Shader {
    pub is_vertex: bool,
    pub major: u8,
    pub minor: u8,
    pub tgsi: String,
    pub num_tokens: u32,
    pub inputs: Vec<Dx9InputMapping>,
    pub used_samplers: u32,
    pub max_const_reg: u32,
    pub uses_int_consts: bool,
    pub uses_bool_consts: bool,
}

#[inline]
fn estimate_tgsi_tokens(tgsi: &str) -> u32 {
    ((tgsi.lines().count() * 8) as u32).max(256)
}

/// Key describing a Fixed-Function Pipeline (FFP) vertex shader configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FfpVsKey {
    pub is_transformed: bool,
    pub has_color0: bool,
    pub has_color1: bool,
    pub texcoord_mask: u8,
}

/// Compact per-stage texture combiner state for FFP pixel shaders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FfpTexStageKey {
    pub color_op: u8,
    pub color_arg1: u8,
    pub color_arg2: u8,
    pub alpha_op: u8,
    pub alpha_arg1: u8,
    pub alpha_arg2: u8,
    pub has_texture: bool,
    pub texcoord_index: u8,
}

impl Default for FfpTexStageKey {
    fn default() -> Self {
        Self {
            color_op: D3DTOP_DISABLE as u8,
            color_arg1: D3DTA_TEXTURE as u8,
            color_arg2: D3DTA_CURRENT as u8,
            alpha_op: D3DTOP_DISABLE as u8,
            alpha_arg1: D3DTA_TEXTURE as u8,
            alpha_arg2: D3DTA_CURRENT as u8,
            has_texture: false,
            texcoord_index: 0,
        }
    }
}

/// Key describing a Fixed-Function Pipeline (FFP) pixel shader configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FfpPsKey {
    pub stages: [FfpTexStageKey; 4],
    pub alpha_test_func: u8,
}

/// Maps a D3D9 semantic `(usage, usage_index)` to a stable TGSI `GENERIC[slot]`.
pub fn semantic_to_generic_slot(usage: u8, usage_index: u8) -> u32 {
    match usage {
        D3DDECLUSAGE_COLOR => (usage_index as u32).min(1),
        D3DDECLUSAGE_TEXCOORD => 2 + (usage_index as u32).min(7),
        D3DDECLUSAGE_NORMAL => 10 + (usage_index as u32).min(1),
        _ => 12 + ((usage as u32 + usage_index as u32) & 3),
    }
}

#[inline]
fn param_reg_type(token: u32) -> u32 {
    ((token >> 28) & 0x7) | ((token >> 8) & 0x18)
}

#[inline]
fn param_reg_num(token: u32) -> u32 {
    token & 0x7FF
}

#[inline]
fn param_has_rel_addr(token: u32) -> bool {
    (token & (1 << 13)) != 0
}

fn format_write_mask(mask: u32) -> String {
    let mut s = String::with_capacity(5);
    if mask != 0 && mask != 0xF {
        s.push('.');
        if (mask & 1) != 0 {
            s.push('x');
        }
        if (mask & 2) != 0 {
            s.push('y');
        }
        if (mask & 4) != 0 {
            s.push('z');
        }
        if (mask & 8) != 0 {
            s.push('w');
        }
    }
    s
}

fn wrap_tgsi_abs(expr: &str) -> String {
    let trimmed = expr.strip_prefix('-').unwrap_or(expr);
    if trimmed.starts_with('|') && trimmed.ends_with('|') {
        trimmed.to_string()
    } else {
        format!("|{trimmed}|")
    }
}

fn format_swizzle(swiz: u32) -> &'static str {
    // Fast path for identity swizzle 0xE4 (x,y,z,w).
    if swiz == 0xE4 {
        return "";
    }
    ""
}

fn format_swizzle_string(swiz: u32) -> String {
    if swiz == 0xE4 {
        return String::new();
    }
    const CH: [char; 4] = ['x', 'y', 'z', 'w'];
    let mut s = String::with_capacity(5);
    s.push('.');
    s.push(CH[(swiz & 3) as usize]);
    s.push(CH[((swiz >> 2) & 3) as usize]);
    s.push(CH[((swiz >> 4) & 3) as usize]);
    s.push(CH[((swiz >> 6) & 3) as usize]);
    s
}

fn sm1_instruction_len(opcode: u32) -> usize {
    match opcode {
        D3DSIO_NOP | D3DSIO_RET | D3DSIO_ELSE | D3DSIO_ENDIF | D3DSIO_ENDLOOP | D3DSIO_ENDREP
        | D3DSIO_BREAK => 0,
        D3DSIO_TEXCOORD | D3DSIO_TEXKILL | D3DSIO_TEX | D3DSIO_IF | D3DSIO_REP => 1,
        D3DSIO_DCL | D3DSIO_MOV | D3DSIO_RCP | D3DSIO_RSQ | D3DSIO_EXP | D3DSIO_LOG
        | D3DSIO_EXPP | D3DSIO_LOGP | D3DSIO_FRC | D3DSIO_ABS | D3DSIO_NRM | D3DSIO_MOVA
        | D3DSIO_LIT | D3DSIO_DSX | D3DSIO_DSY | D3DSIO_LOOP | D3DSIO_IFC | D3DSIO_BREAKC
        | D3DSIO_DEFB => 2,
        D3DSIO_ADD | D3DSIO_SUB | D3DSIO_MUL | D3DSIO_DP3 | D3DSIO_DP4 | D3DSIO_MIN
        | D3DSIO_MAX | D3DSIO_SLT | D3DSIO_SGE | D3DSIO_DST | D3DSIO_POW | D3DSIO_CRS
        | D3DSIO_M4X4 | D3DSIO_M4X3 | D3DSIO_M3X4 | D3DSIO_M3X3 | D3DSIO_M3X2 | D3DSIO_BEM
        | D3DSIO_SETP | D3DSIO_TEXLDL => 3,
        D3DSIO_MAD | D3DSIO_LRP | D3DSIO_CND | D3DSIO_CMP | D3DSIO_DP2ADD | D3DSIO_SGN
        | D3DSIO_SINCOS => 4,
        D3DSIO_DEF | D3DSIO_DEFI | D3DSIO_TEXLDD => 5,
        _ => 0,
    }
}

/// Translates a Direct3D 9 shader bytecode DWORD stream (SM 1.x / 2.0 / 3.0) into VirGL TGSI.
pub fn translate_dx9_to_tgsi(tokens: &[u32]) -> Result<TranslatedDx9Shader, String> {
    if tokens.is_empty() {
        return Err("empty DX9 shader token stream".into());
    }

    let ver = tokens[0];
    let shader_type = ver >> 16;
    let is_vertex = match shader_type {
        0xFFFE => true,
        0xFFFF => false,
        other => {
            return Err(format!(
                "unsupported DX9 shader version token 0x{ver:08X} (type 0x{other:04X})"
            ));
        }
    };
    let major = ((ver >> 8) & 0xFF) as u8;
    let minor = (ver & 0xFF) as u8;

    // First pass: collect declarations (DCL), inline DEF/DEFI/DEFB constants, and used registers.
    let mut dcl_inputs: BTreeMap<u32, (u8, u8)> = BTreeMap::new();
    let mut dcl_vs_outputs: BTreeMap<u32, (u8, u8)> = BTreeMap::new();
    let mut dcl_ps_inputs: BTreeMap<(u32, u32), (u8, u8)> = BTreeMap::new();
    let mut dcl_samplers: BTreeMap<u32, u32> = BTreeMap::new();
    let mut def_floats: BTreeMap<u32, [f32; 4]> = BTreeMap::new();
    let mut def_ints: BTreeMap<u32, [i32; 4]> = BTreeMap::new();
    let mut def_bools: BTreeMap<u32, bool> = BTreeMap::new();

    let mut insts: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut idx = 1usize;
    while idx < tokens.len() {
        let tok = tokens[idx];
        let op = tok & 0xFFFF;
        if op == D3DSIO_END {
            break;
        }
        if op == D3DSIO_COMMENT {
            let skip = ((tok >> 16) & 0x7FFF) as usize;
            idx = idx.saturating_add(1 + skip);
            continue;
        }
        let param_count = if major >= 2 {
            ((tok >> 24) & 0x0F) as usize
        } else {
            sm1_instruction_len(op)
        };
        let end = (idx + 1 + param_count).min(tokens.len());
        let params = &tokens[idx + 1..end];
        idx = end;

        match op {
            D3DSIO_DCL if params.len() >= 2 => {
                let dcl_tok = params[0];
                let reg_tok = params[1];
                let rtype = param_reg_type(reg_tok);
                let rnum = param_reg_num(reg_tok);
                let usage = (dcl_tok & 0x1F) as u8;
                let usage_idx = ((dcl_tok >> 16) & 0x0F) as u8;
                if is_vertex {
                    if rtype == D3DSPR_INPUT {
                        dcl_inputs.insert(rnum, (usage, usage_idx));
                    } else if rtype == D3DSPR_OUTPUT {
                        dcl_vs_outputs.insert(rnum, (usage, usage_idx));
                    }
                } else {
                    if rtype == D3DSPR_SAMPLER {
                        let tex_type = (dcl_tok >> 27) & 0xF;
                        dcl_samplers.insert(rnum, tex_type);
                    } else if rtype == D3DSPR_INPUT {
                        if major >= 3 {
                            dcl_ps_inputs.insert((rtype, rnum), (usage, usage_idx));
                        } else {
                            dcl_ps_inputs.insert((rtype, rnum), (D3DDECLUSAGE_COLOR, rnum as u8));
                        }
                    } else if rtype == D3DSPR_ADDR_OR_TEXTURE {
                        dcl_ps_inputs.insert((rtype, rnum), (D3DDECLUSAGE_TEXCOORD, rnum as u8));
                    }
                }
            }
            D3DSIO_DEF if params.len() >= 5 => {
                let rnum = param_reg_num(params[0]);
                def_floats.insert(
                    rnum,
                    [
                        f32::from_bits(params[1]),
                        f32::from_bits(params[2]),
                        f32::from_bits(params[3]),
                        f32::from_bits(params[4]),
                    ],
                );
            }
            D3DSIO_DEFI if params.len() >= 5 => {
                let rnum = param_reg_num(params[0]);
                def_ints.insert(
                    rnum,
                    [
                        params[1] as i32,
                        params[2] as i32,
                        params[3] as i32,
                        params[4] as i32,
                    ],
                );
            }
            D3DSIO_DEFB if params.len() >= 2 => {
                let rnum = param_reg_num(params[0]);
                def_bools.insert(rnum, params[1] != 0);
            }
            _ => {
                insts.push((tok, params.to_vec()));
            }
        }
    }

    // Build register maps & immediate table.
    let mut immediates: Vec<[f32; 4]> = Vec::new();
    let imm_const_zero = {
        let i = immediates.len();
        immediates.push([0.0, 0.5, 1.0, 2.0]);
        i
    };
    let mut def_float_imm: BTreeMap<u32, usize> = BTreeMap::new();
    for (&rnum, &vals) in &def_floats {
        let imm_idx = immediates.len();
        immediates.push(vals);
        def_float_imm.insert(rnum, imm_idx);
    }
    let mut def_int_imm: BTreeMap<u32, usize> = BTreeMap::new();
    for (&rnum, &vals) in &def_ints {
        let imm_idx = immediates.len();
        immediates.push([vals[0] as f32, vals[1] as f32, vals[2] as f32, vals[3] as f32]);
        def_int_imm.insert(rnum, imm_idx);
    }
    let mut def_bool_imm: BTreeMap<u32, usize> = BTreeMap::new();
    for (&rnum, &val) in &def_bools {
        let imm_idx = immediates.len();
        let fv = if val { 1.0 } else { 0.0 };
        immediates.push([fv, fv, fv, fv]);
        def_bool_imm.insert(rnum, imm_idx);
    }

    // Assign TGSI IN/OUT indices.
    let mut vs_input_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut inputs_meta: Vec<Dx9InputMapping> = Vec::new();
    if is_vertex {
        for (slot, (&reg, &(usage, usage_idx))) in dcl_inputs.iter().enumerate() {
            vs_input_map.insert(reg, slot as u32);
            inputs_meta.push(Dx9InputMapping {
                reg_index: reg,
                usage,
                usage_index: usage_idx,
            });
        }
    }

    // VS outputs: OUT[0] is always POSITION; other outputs map to GENERIC[slot].
    let mut vs_out_generics: BTreeMap<u32, u32> = BTreeMap::new(); // generic_slot -> tgsi OUT idx
    let mut vs_pos_out_reg: Option<u32> = None;
    let mut next_vs_out: u32 = 1; // 0 reserved for POSITION
    if is_vertex {
        for (&rnum, &(usage, usage_idx)) in &dcl_vs_outputs {
            if usage == D3DDECLUSAGE_POSITION {
                vs_pos_out_reg = Some(rnum);
            } else {
                let gslot = semantic_to_generic_slot(usage, usage_idx);
                if !vs_out_generics.contains_key(&gslot) {
                    vs_out_generics.insert(gslot, next_vs_out);
                    next_vs_out += 1;
                }
            }
        }
    }

    // PS inputs: map (rtype, rnum) -> TGSI IN idx and record GENERIC slot.
    let mut ps_in_map: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut ps_in_generics: Vec<(u32, u32)> = Vec::new(); // (tgsi_in_idx, generic_slot)
    let mut ps_uses_vpos = false;
    let mut ps_vpos_in_idx: u32 = 0;
    if !is_vertex {
        for (&key, &(usage, usage_idx)) in &dcl_ps_inputs {
            let in_idx = ps_in_generics.len() as u32;
            let gslot = semantic_to_generic_slot(usage, usage_idx);
            ps_in_map.insert(key, in_idx);
            ps_in_generics.push((in_idx, gslot));
        }
    }

    // Pre-scan instructions for any undeclared temps/inputs/outputs/constants/samplers/addr.
    let mut max_temp: u32 = 0;
    let mut max_const_reg: u32 = 0;
    let mut uses_addr = false;
    let mut uses_int_consts = false;
    let mut uses_bool_consts = false;
    let mut ps_out_colors: BTreeSet<u32> = BTreeSet::new();
    let mut ps_out_depth = false;
    let mut used_samplers: u32 = 0;

    for &(op_tok, ref params) in &insts {
        let op = op_tok & 0xFFFF;
        let mut pi = 0usize;
        while pi < params.len() {
            let p = params[pi];
            let rtype = param_reg_type(p);
            let rnum = param_reg_num(p);
            match rtype {
                D3DSPR_TEMP => {
                    if rnum + 1 > max_temp {
                        max_temp = rnum + 1;
                    }
                }
                D3DSPR_CONST => {
                    if !def_float_imm.contains_key(&rnum) && rnum + 1 > max_const_reg {
                        max_const_reg = rnum + 1;
                    }
                }
                D3DSPR_CONSTINT => {
                    if !def_int_imm.contains_key(&rnum) {
                        uses_int_consts = true;
                    }
                }
                D3DSPR_CONSTBOOL => {
                    if !def_bool_imm.contains_key(&rnum) {
                        uses_bool_consts = true;
                    }
                }
                D3DSPR_SAMPLER => {
                    if rnum < 16 {
                        used_samplers |= 1 << rnum;
                        dcl_samplers.entry(rnum).or_insert(2);
                    }
                }
                D3DSPR_ADDR_OR_TEXTURE => {
                    if is_vertex {
                        uses_addr = true;
                    } else if !ps_in_map.contains_key(&(rtype, rnum)) {
                        let in_idx = ps_in_generics.len() as u32;
                        let gslot = semantic_to_generic_slot(D3DDECLUSAGE_TEXCOORD, rnum as u8);
                        ps_in_map.insert((rtype, rnum), in_idx);
                        ps_in_generics.push((in_idx, gslot));
                    }
                }
                D3DSPR_INPUT => {
                    if is_vertex {
                        if !vs_input_map.contains_key(&rnum) {
                            let slot = vs_input_map.len() as u32;
                            vs_input_map.insert(rnum, slot);
                            inputs_meta.push(Dx9InputMapping {
                                reg_index: rnum,
                                usage: D3DDECLUSAGE_POSITION,
                                usage_index: rnum as u8,
                            });
                        }
                    } else if !ps_in_map.contains_key(&(rtype, rnum)) {
                        let in_idx = ps_in_generics.len() as u32;
                        let gslot = semantic_to_generic_slot(D3DDECLUSAGE_COLOR, rnum as u8);
                        ps_in_map.insert((rtype, rnum), in_idx);
                        ps_in_generics.push((in_idx, gslot));
                    }
                }
                D3DSPR_ATTROUT if is_vertex => {
                    let gslot = semantic_to_generic_slot(D3DDECLUSAGE_COLOR, rnum as u8);
                    if !vs_out_generics.contains_key(&gslot) {
                        vs_out_generics.insert(gslot, next_vs_out);
                        next_vs_out += 1;
                    }
                }
                D3DSPR_OUTPUT if is_vertex => {
                    if major < 3 {
                        let gslot = semantic_to_generic_slot(D3DDECLUSAGE_TEXCOORD, rnum as u8);
                        if !vs_out_generics.contains_key(&gslot) {
                            vs_out_generics.insert(gslot, next_vs_out);
                            next_vs_out += 1;
                        }
                    }
                }
                D3DSPR_COLOROUT if !is_vertex => {
                    ps_out_colors.insert(rnum.min(3));
                }
                D3DSPR_DEPTHOUT if !is_vertex => {
                    ps_out_depth = true;
                }
                D3DSPR_MISCTYPE if !is_vertex && rnum == 0 => {
                    ps_uses_vpos = true;
                }
                _ => {}
            }
            if param_has_rel_addr(p) {
                uses_addr = true;
                if major >= 2 {
                    pi += 1;
                }
            }
            pi += 1;
        }
        if op == D3DSIO_MOVA {
            uses_addr = true;
        }
        if matches!(
            op,
            D3DSIO_M4X4 | D3DSIO_M4X3 | D3DSIO_M3X4 | D3DSIO_M3X3 | D3DSIO_M3X2
        ) && params.len() >= 3
        {
            let rows = match op {
                D3DSIO_M4X4 | D3DSIO_M3X4 => 4u32,
                D3DSIO_M4X3 | D3DSIO_M3X3 => 3u32,
                _ => 2u32,
            };
            let mat_base = param_reg_num(params[2]);
            if mat_base + rows > max_const_reg {
                max_const_reg = (mat_base + rows).min(256);
            }
        }
        if op == D3DSIO_TEX && major == 1 && !is_vertex && !params.is_empty() {
            let rnum = param_reg_num(params[0]);
            if rnum < 16 {
                used_samplers |= 1 << rnum;
                dcl_samplers.entry(rnum).or_insert(2);
            }
        }
    }

    if !is_vertex && ps_out_colors.is_empty() && !ps_out_depth {
        ps_out_colors.insert(0);
    }
    if !is_vertex && ps_uses_vpos {
        ps_vpos_in_idx = ps_in_generics.len() as u32;
    }

    // Reserve 4 scratch temporaries above shader's rN registers.
    let scratch_base = max_temp.max(1);
    let total_temps = scratch_base + 4;
    let s0_tmp = scratch_base;
    let s1_tmp = scratch_base + 1;
    let s2_tmp = scratch_base + 2;
    let s3_tmp = scratch_base + 3;

    // For SM 1.x PS, output comes from r0 at shader end.
    let sm1_ps_r0_out = !is_vertex && major == 1;

    // Emit body instructions into a buffer first so any dynamic immediates are finalized.
    let mut body = String::with_capacity(2048);

    // Helper closure to resolve a DX9 destination parameter to TGSI register name.
    let resolve_dst = |tok: u32| -> Option<(String, u32, bool)> {
        let rtype = param_reg_type(tok);
        let rnum = param_reg_num(tok);
        let mask = (tok >> 16) & 0xF;
        let sat = (tok & 0x0010_0000) != 0;
        let name = match rtype {
            D3DSPR_TEMP => format!("TEMP[{rnum}]"),
            D3DSPR_ADDR_OR_TEXTURE if is_vertex => "ADDR[0]".to_string(),
            D3DSPR_ADDR_OR_TEXTURE => format!("TEMP[{rnum}]"),
            D3DSPR_RASTOUT if is_vertex => {
                if rnum == 0 {
                    "OUT[0]".to_string()
                } else {
                    return None;
                }
            }
            D3DSPR_ATTROUT if is_vertex => {
                let gslot = semantic_to_generic_slot(D3DDECLUSAGE_COLOR, rnum as u8);
                let out_idx = *vs_out_generics.get(&gslot)?;
                format!("OUT[{out_idx}]")
            }
            D3DSPR_OUTPUT if is_vertex => {
                if major >= 3 {
                    if vs_pos_out_reg == Some(rnum) {
                        "OUT[0]".to_string()
                    } else if let Some(&(usage, usage_idx)) = dcl_vs_outputs.get(&rnum) {
                        let gslot = semantic_to_generic_slot(usage, usage_idx);
                        let out_idx = *vs_out_generics.get(&gslot)?;
                        format!("OUT[{out_idx}]")
                    } else {
                        return None;
                    }
                } else {
                    let gslot = semantic_to_generic_slot(D3DDECLUSAGE_TEXCOORD, rnum as u8);
                    let out_idx = *vs_out_generics.get(&gslot)?;
                    format!("OUT[{out_idx}]")
                }
            }
            D3DSPR_COLOROUT if !is_vertex => format!("OUT[{}]", rnum.min(3)),
            D3DSPR_DEPTHOUT if !is_vertex => {
                let depth_idx = ps_out_colors.len() as u32;
                format!("OUT[{depth_idx}]")
            }
            _ => return None,
        };
        Some((name, mask, sat))
    };

    // Helper closure to resolve a DX9 source parameter to TGSI expression (emitting modifier prep into `out_body` if needed).
    let emit_src = |out_body: &mut String, params: &[u32], pi: &mut usize, tmp_reg: u32| -> String {
        if *pi >= params.len() {
            return format!("IMM[{imm_const_zero}].xxxx");
        }
        let tok = params[*pi];
        *pi += 1;
        let has_rel = param_has_rel_addr(tok);
        let rel_tok = if has_rel && major >= 2 && *pi < params.len() {
            let rt = params[*pi];
            *pi += 1;
            Some(rt)
        } else {
            None
        };

        let rtype = param_reg_type(tok);
        let rnum = param_reg_num(tok);
        let swiz = (tok >> 16) & 0xFF;
        let smod = (tok >> 24) & 0x0F;
        let swiz_s = format_swizzle_string(swiz);

        let base = match rtype {
            D3DSPR_TEMP => format!("TEMP[{rnum}]"),
            D3DSPR_INPUT => {
                if is_vertex {
                    let slot = vs_input_map.get(&rnum).copied().unwrap_or(0);
                    format!("IN[{slot}]")
                } else {
                    let slot = ps_in_map.get(&(rtype, rnum)).copied().unwrap_or(0);
                    format!("IN[{slot}]")
                }
            }
            D3DSPR_ADDR_OR_TEXTURE => {
                if is_vertex {
                    "ADDR[0]".to_string()
                } else {
                    let slot = ps_in_map.get(&(rtype, rnum)).copied().unwrap_or(0);
                    format!("IN[{slot}]")
                }
            }
            D3DSPR_CONST | D3DSPR_CONST2 | D3DSPR_CONST3 | D3DSPR_CONST4 => {
                let bank_off = match rtype {
                    D3DSPR_CONST2 => 2048,
                    D3DSPR_CONST3 => 4096,
                    D3DSPR_CONST4 => 6144,
                    _ => 0,
                };
                let full_reg = rnum + bank_off;
                if has_rel {
                    let rel_comp = rel_tok.map(|rt| (rt >> 16) & 3).unwrap_or(0);
                    let comp_ch = ['x', 'y', 'z', 'w'][rel_comp as usize];
                    format!("CONST[0][ADDR[0].{comp_ch}+{full_reg}]")
                } else if let Some(&imm_i) = def_float_imm.get(&full_reg) {
                    format!("IMM[{imm_i}]")
                } else {
                    let clamped = full_reg.min(255);
                    format!("CONST[0][{clamped}]")
                }
            }
            D3DSPR_CONSTINT => {
                if let Some(&imm_i) = def_int_imm.get(&rnum) {
                    format!("IMM[{imm_i}]")
                } else {
                    format!("CONST[0][{}]", 256 + (rnum & 15))
                }
            }
            D3DSPR_CONSTBOOL => {
                if let Some(&imm_i) = def_bool_imm.get(&rnum) {
                    format!("IMM[{imm_i}]")
                } else {
                    format!("CONST[0][{}]", 272 + (rnum & 15))
                }
            }
            D3DSPR_SAMPLER => format!("SAMP[{}]", rnum.min(15)),
            D3DSPR_MISCTYPE if !is_vertex && rnum == 0 => format!("IN[{ps_vpos_in_idx}]"),
            D3DSPR_LOOP => format!("IMM[{imm_const_zero}].xxxx"),
            _ => format!("IMM[{imm_const_zero}].xxxx"),
        };

        let raw = format!("{base}{swiz_s}");
        match smod {
            0 => raw,
            1 => format!("-{raw}"),
            2 => {
                // BIAS: src - 0.5
                let _ = writeln!(out_body, "SUB TEMP[{tmp_reg}], {raw}, IMM[{imm_const_zero}].yyyy");
                format!("TEMP[{tmp_reg}]")
            }
            3 => {
                // BIASNEG: -(src - 0.5)
                let _ = writeln!(out_body, "SUB TEMP[{tmp_reg}], IMM[{imm_const_zero}].yyyy, {raw}");
                format!("TEMP[{tmp_reg}]")
            }
            4 => {
                // SIGN: 2 * src - 1
                let _ = writeln!(
                    out_body,
                    "MAD TEMP[{tmp_reg}], {raw}, IMM[{imm_const_zero}].wwww, -IMM[{imm_const_zero}].zzzz"
                );
                format!("TEMP[{tmp_reg}]")
            }
            5 => {
                // SIGNNEG: 1 - 2 * src
                let _ = writeln!(
                    out_body,
                    "MAD TEMP[{tmp_reg}], -{raw}, IMM[{imm_const_zero}].wwww, IMM[{imm_const_zero}].zzzz"
                );
                format!("TEMP[{tmp_reg}]")
            }
            6 => {
                // COMP: 1 - src
                let _ = writeln!(out_body, "SUB TEMP[{tmp_reg}], IMM[{imm_const_zero}].zzzz, {raw}");
                format!("TEMP[{tmp_reg}]")
            }
            7 => {
                // X2: 2 * src
                let _ = writeln!(out_body, "MUL TEMP[{tmp_reg}], {raw}, IMM[{imm_const_zero}].wwww");
                format!("TEMP[{tmp_reg}]")
            }
            8 => {
                // X2NEG: -2 * src
                let _ = writeln!(out_body, "MUL TEMP[{tmp_reg}], -{raw}, IMM[{imm_const_zero}].wwww");
                format!("TEMP[{tmp_reg}]")
            }
            11 => format!("|{raw}|"),
            12 => format!("-|{raw}|"),
            13 => {
                let _ = writeln!(out_body, "SUB TEMP[{tmp_reg}], IMM[{imm_const_zero}].zzzz, {raw}");
                format!("TEMP[{tmp_reg}]")
            }
            _ => raw,
        }
    };

    for &(op_tok, ref params) in &insts {
        let op = op_tok & 0xFFFF;
        let op_ctrl = (op_tok >> 16) & 0xFF;

        if op == D3DSIO_NOP {
            continue;
        }
        if op == D3DSIO_ELSE {
            body.push_str("ELSE\n");
            continue;
        }
        if op == D3DSIO_ENDIF {
            body.push_str("ENDIF\n");
            continue;
        }
        if op == D3DSIO_ENDLOOP || op == D3DSIO_ENDREP {
            body.push_str("ENDLOOP\n");
            continue;
        }
        if op == D3DSIO_BREAK {
            body.push_str("BRK\n");
            continue;
        }
        if op == D3DSIO_RET {
            body.push_str("RET\n");
            continue;
        }
        if op == D3DSIO_IF {
            let mut pi = 0;
            let cond = emit_src(&mut body, params, &mut pi, s0_tmp);
            let _ = writeln!(body, "IF {cond}.xxxx");
            continue;
        }
        if op == D3DSIO_IFC || op == D3DSIO_BREAKC {
            let mut pi = 0;
            let a = emit_src(&mut body, params, &mut pi, s0_tmp);
            let b = emit_src(&mut body, params, &mut pi, s1_tmp);
            // D3DSPC_GT=1, EQ=2, GE=3, LT=4, NE=5, LE=6
            let cmp_op = match op_ctrl & 0x7 {
                1 => Some(("SLT", b.as_str(), a.as_str())),
                2 => Some(("SEQ", a.as_str(), b.as_str())),
                3 => Some(("SGE", a.as_str(), b.as_str())),
                4 => Some(("SLT", a.as_str(), b.as_str())),
                5 => Some(("SNE", a.as_str(), b.as_str())),
                6 => Some(("SGE", b.as_str(), a.as_str())),
                _ => None,
            };
            if let Some((cop, lhs, rhs)) = cmp_op {
                let _ = writeln!(body, "{cop} TEMP[{s2_tmp}].x, {lhs}, {rhs}");
                if op == D3DSIO_IFC {
                    let _ = writeln!(body, "IF TEMP[{s2_tmp}].xxxx");
                } else {
                    let _ = writeln!(body, "IF TEMP[{s2_tmp}].xxxx\nBRK\nENDIF");
                }
            }
            continue;
        }
        if op == D3DSIO_TEXKILL && !params.is_empty() {
            let mut pi = 0;
            let src = emit_src(&mut body, params, &mut pi, s0_tmp);
            let _ = writeln!(body, "KILL_IF {src}");
            continue;
        }
        if op == D3DSIO_LOOP || op == D3DSIO_REP {
            body.push_str("BGNLOOP\n");
            continue;
        }

        if params.is_empty() {
            continue;
        }

        let dst_tok = params[0];
        let mut pi = 1usize;
        if param_has_rel_addr(dst_tok) && major >= 2 && pi < params.len() {
            pi += 1;
        }

        let Some((dst_name, write_mask, sat)) = resolve_dst(dst_tok) else {
            continue;
        };
        let mask_str = format_write_mask(write_mask);
        let sat_suf = if sat { "_SAT" } else { "" };
        let dst_full = format!("{dst_name}{mask_str}");

        match op {
            D3DSIO_MOV => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "MOV{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_MOVA => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "ARL ADDR[0].x, {s0}");
            }
            D3DSIO_ADD => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "ADD{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_SUB => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "SUB{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_MUL => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "MUL{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_MAD => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let s2 = emit_src(&mut body, params, &mut pi, s2_tmp);
                let _ = writeln!(body, "MAD{sat_suf} {dst_full}, {s0}, {s1}, {s2}");
            }
            D3DSIO_RCP => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "RCP{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_RSQ => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let abs_s0 = wrap_tgsi_abs(&s0);
                let _ = writeln!(body, "RSQ{sat_suf} {dst_full}, {abs_s0}");
            }
            D3DSIO_DP3 => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "DP3{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_DP4 => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "DP4{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_DP2ADD => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let s2 = emit_src(&mut body, params, &mut pi, s2_tmp);
                let _ = writeln!(body, "MUL TEMP[{s3_tmp}].xy, {s0}, {s1}");
                let _ = writeln!(body, "ADD TEMP[{s3_tmp}].x, TEMP[{s3_tmp}].x, TEMP[{s3_tmp}].y");
                let _ = writeln!(body, "ADD{sat_suf} {dst_full}, TEMP[{s3_tmp}].xxxx, {s2}");
            }
            D3DSIO_MIN => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "MIN{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_MAX => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "MAX{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_SLT => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "SLT{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_SGE => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "SGE{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_EXP | D3DSIO_EXPP => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "EX2{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_LOG | D3DSIO_LOGP => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let abs_s0 = wrap_tgsi_abs(&s0);
                let _ = writeln!(body, "LG2{sat_suf} {dst_full}, {abs_s0}");
            }
            D3DSIO_POW => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let abs_s0 = wrap_tgsi_abs(&s0);
                let _ = writeln!(body, "POW{sat_suf} {dst_full}, {abs_s0}, {s1}");
            }
            D3DSIO_FRC => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "FRC{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_ABS => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let abs_s0 = wrap_tgsi_abs(&s0);
                let _ = writeln!(body, "MOV{sat_suf} {dst_full}, {abs_s0}");
            }
            D3DSIO_NRM => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "DP3 TEMP[{s3_tmp}].x, {s0}, {s0}");
                let _ = writeln!(body, "RSQ TEMP[{s3_tmp}].x, TEMP[{s3_tmp}].xxxx");
                let _ = writeln!(body, "MUL{sat_suf} {dst_full}, {s0}, TEMP[{s3_tmp}].xxxx");
            }
            D3DSIO_LRP => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let s2 = emit_src(&mut body, params, &mut pi, s2_tmp);
                let _ = writeln!(body, "LRP{sat_suf} {dst_full}, {s0}, {s1}, {s2}");
            }
            D3DSIO_CMP => {
                // D3D9 CMP: dst = (s0 >= 0) ? s1 : s2.
                // TGSI CMP: dst = (s0 < 0) ? arg1 : arg2 -> swap s1 & s2!
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let s2 = emit_src(&mut body, params, &mut pi, s2_tmp);
                let _ = writeln!(body, "CMP{sat_suf} {dst_full}, {s0}, {s2}, {s1}");
            }
            D3DSIO_CND => {
                // SM 1.x CND: dst = (s0 > 0.5) ? s1 : s2.
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let s2 = emit_src(&mut body, params, &mut pi, s2_tmp);
                let _ = writeln!(body, "SUB TEMP[{s3_tmp}], IMM[{imm_const_zero}].yyyy, {s0}");
                let _ = writeln!(body, "CMP{sat_suf} {dst_full}, TEMP[{s3_tmp}], {s1}, {s2}");
            }
            D3DSIO_LIT => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "LIT{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_DST => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "DST{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_CRS => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let s1 = emit_src(&mut body, params, &mut pi, s1_tmp);
                let _ = writeln!(body, "XPD{sat_suf} {dst_full}, {s0}, {s1}");
            }
            D3DSIO_SGN => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "SSG{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_SINCOS => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                if (write_mask & 1) != 0 {
                    let _ = writeln!(body, "COS{sat_suf} {dst_name}.x, {s0}");
                }
                if (write_mask & 2) != 0 {
                    let _ = writeln!(body, "SIN{sat_suf} {dst_name}.y, {s0}");
                }
            }
            D3DSIO_DSX => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "DDX{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_DSY => {
                let s0 = emit_src(&mut body, params, &mut pi, s0_tmp);
                let _ = writeln!(body, "DDY{sat_suf} {dst_full}, {s0}");
            }
            D3DSIO_M4X4 | D3DSIO_M4X3 | D3DSIO_M3X4 | D3DSIO_M3X3 | D3DSIO_M3X2 => {
                let rows = match op {
                    D3DSIO_M4X4 | D3DSIO_M3X4 => 4u32,
                    D3DSIO_M4X3 | D3DSIO_M3X3 => 3u32,
                    _ => 2u32,
                };
                let dp_op = if op == D3DSIO_M4X4 || op == D3DSIO_M4X3 {
                    "DP4"
                } else {
                    "DP3"
                };
                let v_src = emit_src(&mut body, params, &mut pi, s0_tmp);
                if pi < params.len() {
                    let mat_tok = params[pi];
                    let mat_base = param_reg_num(mat_tok);
                    let comps = ['x', 'y', 'z', 'w'];
                    for r in 0..rows {
                        let bit = 1u32 << r;
                        if write_mask == 0 || (write_mask & bit) != 0 {
                            let c_reg = (mat_base + r).min(255);
                            let _ = writeln!(
                                body,
                                "{dp_op}{sat_suf} {dst_name}.{}, {v_src}, CONST[0][{c_reg}]",
                                comps[r as usize]
                            );
                        }
                    }
                }
            }
            D3DSIO_TEX => {
                if major == 1 {
                    // ps_1_1..1_3: `tex tN` samples SAMP[N] with IN[tN]
                    let rnum = param_reg_num(dst_tok);
                    let in_slot = ps_in_map
                        .get(&(D3DSPR_ADDR_OR_TEXTURE, rnum))
                        .copied()
                        .unwrap_or(0);
                    let _ = writeln!(body, "TEX{sat_suf} {dst_full}, IN[{in_slot}], SAMP[{rnum}], 2D");
                } else {
                    let coord = emit_src(&mut body, params, &mut pi, s0_tmp);
                    let samp_tok = if pi < params.len() { params[pi] } else { 0 };
                    let samp_idx = param_reg_num(samp_tok).min(15);
                    let tex_target = match dcl_samplers.get(&samp_idx).copied().unwrap_or(2) {
                        3 => "CUBE",
                        4 => "3D",
                        _ => "2D",
                    };
                    let tgsi_tex = match op_ctrl & 0x3 {
                        1 => "TXP",
                        2 => "TXB",
                        _ => "TEX",
                    };
                    let _ = writeln!(
                        body,
                        "{tgsi_tex}{sat_suf} {dst_full}, {coord}, SAMP[{samp_idx}], {tex_target}"
                    );
                }
            }
            D3DSIO_TEXLDL => {
                let coord = emit_src(&mut body, params, &mut pi, s0_tmp);
                let samp_tok = if pi < params.len() { params[pi] } else { 0 };
                let samp_idx = param_reg_num(samp_tok).min(15);
                let tex_target = match dcl_samplers.get(&samp_idx).copied().unwrap_or(2) {
                    3 => "CUBE",
                    4 => "3D",
                    _ => "2D",
                };
                let _ = writeln!(
                    body,
                    "TXL{sat_suf} {dst_full}, {coord}, SAMP[{samp_idx}], {tex_target}"
                );
            }
            D3DSIO_TEXLDD => {
                let coord = emit_src(&mut body, params, &mut pi, s0_tmp);
                let samp_tok = if pi < params.len() { params[pi] } else { 0 };
                pi += 1;
                let ddx = emit_src(&mut body, params, &mut pi, s1_tmp);
                let ddy = emit_src(&mut body, params, &mut pi, s2_tmp);
                let samp_idx = param_reg_num(samp_tok).min(15);
                let tex_target = match dcl_samplers.get(&samp_idx).copied().unwrap_or(2) {
                    3 => "CUBE",
                    4 => "3D",
                    _ => "2D",
                };
                let _ = writeln!(
                    body,
                    "TXD{sat_suf} {dst_full}, {coord}, {ddx}, {ddy}, SAMP[{samp_idx}], {tex_target}"
                );
            }
            D3DSIO_TEXCOORD if major == 1 && !is_vertex => {
                let rnum = param_reg_num(dst_tok);
                let in_slot = ps_in_map
                    .get(&(D3DSPR_ADDR_OR_TEXTURE, rnum))
                    .copied()
                    .unwrap_or(0);
                let _ = writeln!(body, "MOV_SAT {dst_full}, IN[{in_slot}]");
            }
            _ => {}
        }
    }

    if sm1_ps_r0_out {
        body.push_str("MOV OUT[0], TEMP[0]\n");
    }

    // Assemble final TGSI text with declarations header.
    let mut tgsi = String::with_capacity(body.len() + 512);
    if is_vertex {
        tgsi.push_str("VERT\n");
        for slot in 0..vs_input_map.len() {
            let _ = writeln!(tgsi, "DCL IN[{slot}]");
        }
        tgsi.push_str("DCL OUT[0], POSITION\n");
        for (&gslot, &out_idx) in &vs_out_generics {
            let _ = writeln!(tgsi, "DCL OUT[{out_idx}], GENERIC[{gslot}]");
        }
    } else {
        tgsi.push_str("FRAG\nPROPERTY FS_COORD_ORIGIN UPPER_LEFT\nPROPERTY FS_COORD_PIXEL_CENTER HALF_INTEGER\n");
        for &(in_idx, gslot) in &ps_in_generics {
            let _ = writeln!(tgsi, "DCL IN[{in_idx}], GENERIC[{gslot}], PERSPECTIVE");
        }
        if ps_uses_vpos {
            let _ = writeln!(tgsi, "DCL IN[{ps_vpos_in_idx}], POSITION, LINEAR");
        }
        for &rt in &ps_out_colors {
            let _ = writeln!(tgsi, "DCL OUT[{rt}], COLOR[{rt}]");
        }
        if ps_out_depth {
            let depth_idx = ps_out_colors.len();
            let _ = writeln!(tgsi, "DCL OUT[{depth_idx}], POSITION");
        }
    }

    for (&samp_idx, &tex_type) in &dcl_samplers {
        let target = match tex_type {
            3 => "CUBE",
            4 => "3D",
            _ => "2D",
        };
        let _ = writeln!(tgsi, "DCL SAMP[{samp_idx}]");
        let _ = writeln!(tgsi, "DCL SVIEW[{samp_idx}], {target}, FLOAT");
    }

    let const_total = if uses_bool_consts {
        288
    } else if uses_int_consts {
        272
    } else {
        max_const_reg.min(256)
    };
    if const_total == 1 {
        tgsi.push_str("DCL CONST[0][0]\n");
    } else if const_total > 1 {
        let _ = writeln!(tgsi, "DCL CONST[0][0..{}]", const_total - 1);
    }

    if total_temps == 1 {
        tgsi.push_str("DCL TEMP[0]\n");
    } else if total_temps > 1 {
        let _ = writeln!(tgsi, "DCL TEMP[0..{}]", total_temps - 1);
    }
    if uses_addr {
        tgsi.push_str("DCL ADDR[0]\n");
    }
    for (idx, imm) in immediates.iter().enumerate() {
        let _ = writeln!(
            tgsi,
            "IMM[{idx}] FLT32 {{ {:.6}, {:.6}, {:.6}, {:.6} }}",
            imm[0], imm[1], imm[2], imm[3]
        );
    }
    tgsi.push_str(&body);
    tgsi.push_str("END\n");

    let _ = format_swizzle(0xE4);
    let num_tokens = estimate_tgsi_tokens(&tgsi);

    Ok(TranslatedDx9Shader {
        is_vertex,
        major,
        minor,
        tgsi,
        num_tokens,
        inputs: inputs_meta,
        used_samplers,
        max_const_reg: const_total,
        uses_int_consts,
        uses_bool_consts,
    })
}

/// Synthesizes a Fixed-Function Pipeline (FFP) VirGL TGSI vertex shader.
///
/// Constant buffer 0 layout for FFP VS:
/// - If `is_transformed == true`: `CONST[0][0]` = `(2/vp_w, -2/vp_h, -1 - 2*vp_x/vp_w, 1 + 2*vp_y/vp_h)`.
/// - If `is_transformed == false`: `CONST[0][0..3]` = column-major `World * View * Projection` matrix.
pub fn synthesize_ffp_vs(key: FfpVsKey) -> TranslatedDx9Shader {
    let mut inputs = Vec::new();
    let mut tgsi = String::with_capacity(512);
    tgsi.push_str("VERT\n");

    let pos_usage = if key.is_transformed {
        D3DDECLUSAGE_POSITIONT
    } else {
        D3DDECLUSAGE_POSITION
    };
    inputs.push(Dx9InputMapping {
        reg_index: 0,
        usage: pos_usage,
        usage_index: 0,
    });
    let mut next_in: u32 = 1;
    let color0_in = if key.has_color0 {
        let idx = next_in;
        inputs.push(Dx9InputMapping {
            reg_index: idx,
            usage: D3DDECLUSAGE_COLOR,
            usage_index: 0,
        });
        next_in += 1;
        Some(idx)
    } else {
        None
    };
    let color1_in = if key.has_color1 {
        let idx = next_in;
        inputs.push(Dx9InputMapping {
            reg_index: idx,
            usage: D3DDECLUSAGE_COLOR,
            usage_index: 1,
        });
        next_in += 1;
        Some(idx)
    } else {
        None
    };
    let mut tc_ins: [Option<u32>; 4] = [None; 4];
    for tc in 0..4u8 {
        if (key.texcoord_mask & (1 << tc)) != 0 {
            let idx = next_in;
            inputs.push(Dx9InputMapping {
                reg_index: idx,
                usage: D3DDECLUSAGE_TEXCOORD,
                usage_index: tc,
            });
            next_in += 1;
            tc_ins[tc as usize] = Some(idx);
        }
    }

    for i in 0..next_in {
        let _ = writeln!(tgsi, "DCL IN[{i}]");
    }
    tgsi.push_str("DCL OUT[0], POSITION\n");
    tgsi.push_str("DCL OUT[1], GENERIC[0]\n");
    let mut next_out: u32 = 2;
    let color1_out = if color1_in.is_some() {
        let o = next_out;
        let _ = writeln!(tgsi, "DCL OUT[{o}], GENERIC[1]");
        next_out += 1;
        Some(o)
    } else {
        None
    };
    let mut tc_outs: [Option<u32>; 4] = [None; 4];
    for tc in 0..4u32 {
        if tc_ins[tc as usize].is_some() {
            let o = next_out;
            let _ = writeln!(tgsi, "DCL OUT[{o}], GENERIC[{}]", 2 + tc);
            next_out += 1;
            tc_outs[tc as usize] = Some(o);
        }
    }

    if key.is_transformed {
        tgsi.push_str("DCL CONST[0][0]\n");
    } else {
        tgsi.push_str("DCL CONST[0][0..3]\n");
    }
    tgsi.push_str("DCL TEMP[0..1]\n");
    tgsi.push_str("IMM[0] FLT32 { 0.000000, 1.000000, 0.000000, 1.000000 }\n");

    if key.is_transformed {
        tgsi.push_str("MAD TEMP[0].xy, IN[0].xyyy, CONST[0][0].xyyy, CONST[0][0].zwww\n");
        tgsi.push_str("MOV TEMP[0].z, IN[0].zzzz\n");
        tgsi.push_str("MOV TEMP[0].w, IMM[0].yyyy\n");
        tgsi.push_str("MOV OUT[0], TEMP[0]\n");
    } else {
        tgsi.push_str("MOV TEMP[1].xyz, IN[0].xyzx\n");
        tgsi.push_str("MOV TEMP[1].w, IMM[0].yyyy\n");
        tgsi.push_str("DP4 OUT[0].x, TEMP[1], CONST[0][0]\n");
        tgsi.push_str("DP4 OUT[0].y, TEMP[1], CONST[0][1]\n");
        tgsi.push_str("DP4 OUT[0].z, TEMP[1], CONST[0][2]\n");
        tgsi.push_str("DP4 OUT[0].w, TEMP[1], CONST[0][3]\n");
    }

    if let Some(c0) = color0_in {
        let _ = writeln!(tgsi, "MOV OUT[1], IN[{c0}]");
    } else {
        tgsi.push_str("MOV OUT[1], IMM[0].yyyy\n");
    }
    if let (Some(c1_i), Some(c1_o)) = (color1_in, color1_out) {
        let _ = writeln!(tgsi, "MOV OUT[{c1_o}], IN[{c1_i}]");
    }
    for tc in 0..4usize {
        if let (Some(ti), Some(to)) = (tc_ins[tc], tc_outs[tc]) {
            let _ = writeln!(tgsi, "MOV OUT[{to}], IN[{ti}]");
        }
    }
    tgsi.push_str("END\n");
    let num_tokens = estimate_tgsi_tokens(&tgsi);

    TranslatedDx9Shader {
        is_vertex: true,
        major: 2,
        minor: 0,
        tgsi,
        num_tokens,
        inputs,
        used_samplers: 0,
        max_const_reg: if key.is_transformed { 1 } else { 4 },
        uses_int_consts: false,
        uses_bool_consts: false,
    }
}

/// Synthesizes a Fixed-Function Pipeline (FFP) VirGL TGSI pixel shader.
///
/// Constant buffer 0 layout for FFP PS:
/// - `CONST[0][0]` = `D3DRS_TEXTUREFACTOR` RGBA float4
/// - `CONST[0][1]` = `(alpha_ref, 0.0, 0.0, 0.0)`
pub fn synthesize_ffp_ps(key: FfpPsKey) -> TranslatedDx9Shader {
    let mut tgsi = String::with_capacity(1024);
    tgsi.push_str(
        "FRAG\nPROPERTY FS_COORD_ORIGIN UPPER_LEFT\nPROPERTY FS_COORD_PIXEL_CENTER HALF_INTEGER\n",
    );
    tgsi.push_str("DCL IN[0], GENERIC[0], PERSPECTIVE\n");

    let mut tc_in_slots: BTreeMap<u8, u32> = BTreeMap::new();
    let mut used_samplers: u32 = 0;
    for (stage_idx, st) in key.stages.iter().enumerate() {
        if st.color_op as u32 == D3DTOP_DISABLE {
            break;
        }
        if st.has_texture {
            used_samplers |= 1 << stage_idx;
            let tc = st.texcoord_index & 3;
            if !tc_in_slots.contains_key(&tc) {
                let in_idx = 1 + tc_in_slots.len() as u32;
                tc_in_slots.insert(tc, in_idx);
                let _ = writeln!(
                    tgsi,
                    "DCL IN[{in_idx}], GENERIC[{}], PERSPECTIVE",
                    2 + tc as u32
                );
            }
        }
    }

    tgsi.push_str("DCL OUT[0], COLOR[0]\n");
    for s in 0..4u32 {
        if (used_samplers & (1 << s)) != 0 {
            let _ = writeln!(tgsi, "DCL SAMP[{s}]");
            let _ = writeln!(tgsi, "DCL SVIEW[{s}], 2D, FLOAT");
        }
    }
    tgsi.push_str("DCL CONST[0][0..1]\n");
    // TEMP[0] = current, TEMP[1] = sampled tex, TEMP[2] = arg1, TEMP[3] = arg2, TEMP[4] = scratch
    tgsi.push_str("DCL TEMP[0..4]\n");
    tgsi.push_str("IMM[0] FLT32 { 0.000000, 0.500000, 1.000000, 2.000000 }\n");
    tgsi.push_str("IMM[1] FLT32 { 4.000000, 0.000000, 0.000000, 0.000000 }\n");

    // Initialize current color from diffuse (IN[0]).
    tgsi.push_str("MOV TEMP[0], IN[0]\n");

    let emit_arg = |tgsi: &mut String, arg: u8, dst_tmp: u32, stage_idx: usize, has_tex: bool| {
        let sel = (arg as u32) & D3DTA_SELECTMASK;
        let src = match sel {
            D3DTA_DIFFUSE => "IN[0]",
            D3DTA_CURRENT => {
                if stage_idx == 0 {
                    "IN[0]"
                } else {
                    "TEMP[0]"
                }
            }
            D3DTA_TEXTURE => {
                if has_tex {
                    "TEMP[1]"
                } else {
                    "IMM[0].zzzz"
                }
            }
            D3DTA_TFACTOR => "CONST[0][0]",
            _ => "IMM[0].zzzz",
        };
        let swiz = if ((arg as u32) & D3DTA_ALPHAREPLICATE) != 0 {
            ".wwww"
        } else {
            ""
        };
        if ((arg as u32) & D3DTA_COMPLEMENT) != 0 {
            let _ = writeln!(tgsi, "SUB TEMP[{dst_tmp}], IMM[0].zzzz, {src}{swiz}");
        } else {
            let _ = writeln!(tgsi, "MOV TEMP[{dst_tmp}], {src}{swiz}");
        }
    };

    for (stage_idx, st) in key.stages.iter().enumerate() {
        let cop = st.color_op as u32;
        if cop == D3DTOP_DISABLE {
            break;
        }
        if st.has_texture {
            let tc_in = tc_in_slots.get(&(st.texcoord_index & 3)).copied().unwrap_or(1);
            let _ = writeln!(tgsi, "TEX TEMP[1], IN[{tc_in}], SAMP[{stage_idx}], 2D");
        }
        emit_arg(&mut tgsi, st.color_arg1, 2, stage_idx, st.has_texture);
        emit_arg(&mut tgsi, st.color_arg2, 3, stage_idx, st.has_texture);
        match cop {
            D3DTOP_SELECTARG1 => tgsi.push_str("MOV TEMP[4].xyz, TEMP[2]\n"),
            D3DTOP_SELECTARG2 => tgsi.push_str("MOV TEMP[4].xyz, TEMP[3]\n"),
            D3DTOP_MODULATE => tgsi.push_str("MUL TEMP[4].xyz, TEMP[2], TEMP[3]\n"),
            D3DTOP_MODULATE2X => {
                tgsi.push_str("MUL TEMP[4].xyz, TEMP[2], TEMP[3]\n");
                tgsi.push_str("MUL_SAT TEMP[4].xyz, TEMP[4], IMM[0].wwww\n");
            }
            D3DTOP_MODULATE4X => {
                tgsi.push_str("MUL TEMP[4].xyz, TEMP[2], TEMP[3]\n");
                tgsi.push_str("MUL_SAT TEMP[4].xyz, TEMP[4], IMM[1].xxxx\n");
            }
            D3DTOP_ADD => tgsi.push_str("ADD_SAT TEMP[4].xyz, TEMP[2], TEMP[3]\n"),
            D3DTOP_ADDSIGNED => {
                tgsi.push_str("ADD TEMP[4].xyz, TEMP[2], TEMP[3]\n");
                tgsi.push_str("SUB_SAT TEMP[4].xyz, TEMP[4], IMM[0].yyyy\n");
            }
            D3DTOP_ADDSIGNED2X => {
                tgsi.push_str("ADD TEMP[4].xyz, TEMP[2], TEMP[3]\n");
                tgsi.push_str("SUB TEMP[4].xyz, TEMP[4], IMM[0].yyyy\n");
                tgsi.push_str("MUL_SAT TEMP[4].xyz, TEMP[4], IMM[0].wwww\n");
            }
            D3DTOP_SUBTRACT => tgsi.push_str("SUB_SAT TEMP[4].xyz, TEMP[2], TEMP[3]\n"),
            D3DTOP_BLENDDIFFUSEALPHA => {
                tgsi.push_str("LRP TEMP[4].xyz, IN[0].wwww, TEMP[2], TEMP[3]\n");
            }
            D3DTOP_BLENDTEXTUREALPHA => {
                if st.has_texture {
                    tgsi.push_str("LRP TEMP[4].xyz, TEMP[1].wwww, TEMP[2], TEMP[3]\n");
                } else {
                    tgsi.push_str("MOV TEMP[4].xyz, TEMP[2]\n");
                }
            }
            D3DTOP_BLENDFACTORALPHA => {
                tgsi.push_str("LRP TEMP[4].xyz, CONST[0][0].wwww, TEMP[2], TEMP[3]\n");
            }
            D3DTOP_BLENDCURRENTALPHA => {
                tgsi.push_str("LRP TEMP[4].xyz, TEMP[0].wwww, TEMP[2], TEMP[3]\n");
            }
            _ => tgsi.push_str("MUL TEMP[4].xyz, TEMP[2], TEMP[3]\n"),
        }

        let aop = st.alpha_op as u32;
        if aop != D3DTOP_DISABLE {
            emit_arg(&mut tgsi, st.alpha_arg1, 2, stage_idx, st.has_texture);
            emit_arg(&mut tgsi, st.alpha_arg2, 3, stage_idx, st.has_texture);
            match aop {
                D3DTOP_SELECTARG1 => tgsi.push_str("MOV TEMP[4].w, TEMP[2].wwww\n"),
                D3DTOP_SELECTARG2 => tgsi.push_str("MOV TEMP[4].w, TEMP[3].wwww\n"),
                D3DTOP_MODULATE => tgsi.push_str("MUL TEMP[4].w, TEMP[2].wwww, TEMP[3].wwww\n"),
                D3DTOP_ADD => tgsi.push_str("ADD_SAT TEMP[4].w, TEMP[2].wwww, TEMP[3].wwww\n"),
                D3DTOP_SUBTRACT => tgsi.push_str("SUB_SAT TEMP[4].w, TEMP[2].wwww, TEMP[3].wwww\n"),
                _ => tgsi.push_str("MUL TEMP[4].w, TEMP[2].wwww, TEMP[3].wwww\n"),
            }
            tgsi.push_str("MOV TEMP[0], TEMP[4]\n");
        } else {
            tgsi.push_str("MOV TEMP[0].xyz, TEMP[4]\n");
        }
    }

    // Optional D3D9 alpha test (D3DCMP_NEVER=1 .. D3DCMP_ALWAYS=8)
    match key.alpha_test_func {
        1 => {
            // NEVER
            tgsi.push_str("KILL\n");
        }
        2 => {
            // LESS: keep if a < ref -> kill if ref - a <= 0 (approx: kill if a - ref >= 0 -> kill_if ref - a - eps? Use SGE)
            tgsi.push_str("SGE TEMP[4].x, TEMP[0].wwww, CONST[0][1].xxxx\n");
            tgsi.push_str("KILL_IF -TEMP[4].xxxx\n");
        }
        3 => {
            // EQUAL: kill if a != ref
            tgsi.push_str("SNE TEMP[4].x, TEMP[0].wwww, CONST[0][1].xxxx\n");
            tgsi.push_str("KILL_IF -TEMP[4].xxxx\n");
        }
        4 => {
            // LESSEQUAL: kill if a > ref
            tgsi.push_str("SLT TEMP[4].x, CONST[0][1].xxxx, TEMP[0].wwww\n");
            tgsi.push_str("KILL_IF -TEMP[4].xxxx\n");
        }
        5 => {
            // GREATER: kill if a <= ref -> SGE(ref, a)
            tgsi.push_str("SGE TEMP[4].x, CONST[0][1].xxxx, TEMP[0].wwww\n");
            tgsi.push_str("KILL_IF -TEMP[4].xxxx\n");
        }
        6 => {
            // NOTEQUAL: kill if a == ref
            tgsi.push_str("SEQ TEMP[4].x, TEMP[0].wwww, CONST[0][1].xxxx\n");
            tgsi.push_str("KILL_IF -TEMP[4].xxxx\n");
        }
        7 => {
            // GREATEREQUAL: kill if a < ref -> SUB(a, ref) < 0
            tgsi.push_str("SUB TEMP[4].x, TEMP[0].wwww, CONST[0][1].xxxx\n");
            tgsi.push_str("KILL_IF TEMP[4].xxxx\n");
        }
        _ => {}
    }

    tgsi.push_str("MOV OUT[0], TEMP[0]\nEND\n");
    let num_tokens = estimate_tgsi_tokens(&tgsi);

    TranslatedDx9Shader {
        is_vertex: false,
        major: 2,
        minor: 0,
        tgsi,
        num_tokens,
        inputs: Vec::new(),
        used_samplers,
        max_const_reg: 2,
        uses_int_consts: false,
        uses_bool_consts: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_sm2_vertex_and_pixel_shaders() {
        // Minimal vs_2_0:
        // dcl_position v0
        // dcl_color v1
        // mov oPos, v0
        // mov oD0, v1
        // end
        let vs_tokens: &[u32] = &[
            0xFFFE_0200,
            (2 << 24) | D3DSIO_DCL,
            0x8000_0000, // POSITION0
            0x900F_0000, // v0 (INPUT=1 -> (1<<28) = 0x1000_0000 + bit31)
            (2 << 24) | D3DSIO_DCL,
            0x8000_000A, // COLOR0
            0x900F_0001, // v1
            (2 << 24) | D3DSIO_MOV,
            0xC00F_0000, // oPos (RASTOUT=4 -> 0x4000_0000 + bit31 = 0xC000_0000)
            0x90E4_0000, // v0
            (2 << 24) | D3DSIO_MOV,
            0xD00F_0000, // oD0 (ATTROUT=5 -> 0x5000_0000 + bit31 = 0xD000_0000)
            0x90E4_0001, // v1
            D3DSIO_END,
        ];
        let vs = translate_dx9_to_tgsi(vs_tokens).expect("vs_2_0 translate");
        assert!(vs.is_vertex);
        assert!(vs.tgsi.contains("DCL OUT[0], POSITION"));
        assert!(vs.tgsi.contains("DCL OUT[1], GENERIC[0]"));
        assert!(vs.tgsi.contains("MOV OUT[0], IN[0]"));
        assert!(vs.tgsi.contains("MOV OUT[1], IN[1]"));

        // Minimal ps_2_0:
        // dcl v0
        // dcl t0.xy
        // dcl_2d s0
        // texld r0, t0, s0
        // mul r0, r0, v0
        // mov oC0, r0
        // end
        let ps_tokens: &[u32] = &[
            0xFFFF_0200,
            (2 << 24) | D3DSIO_DCL,
            0x8000_0000,
            0x900F_0000, // v0
            (2 << 24) | D3DSIO_DCL,
            0x8000_0000,
            0xB003_0000, // t0 (TEXTURE=3 -> 0x3000_0000 + bit31)
            (2 << 24) | D3DSIO_DCL,
            0x9000_0000, // 2D (2 << 27 = 0x1000_0000 + bit31)
            0xA00F_0800, // s0 (SAMPLER=10: low3=2<<28=0x2000_0000, hi2=1<<11=0x800)
            (3 << 24) | D3DSIO_TEX,
            0x800F_0000, // r0
            0xB0E4_0000, // t0
            0xA0E4_0800, // s0
            (3 << 24) | D3DSIO_MUL,
            0x800F_0000, // r0
            0x80E4_0000, // r0
            0x90E4_0000, // v0
            (2 << 24) | D3DSIO_MOV,
            0x800F_0800, // oC0 (COLOROUT=8: low3=0, hi2=1<<11=0x800)
            0x80E4_0000, // r0
            D3DSIO_END,
        ];
        let ps = translate_dx9_to_tgsi(ps_tokens).expect("ps_2_0 translate");
        assert!(!ps.is_vertex);
        assert_eq!(ps.used_samplers, 1);
        assert!(ps.tgsi.contains("DCL SAMP[0]"));
        assert!(ps.tgsi.contains("TEX TEMP[0], IN[1], SAMP[0], 2D"));
        assert!(ps.tgsi.contains("MUL TEMP[0], TEMP[0], IN[0]"));
        assert!(ps.tgsi.contains("MOV OUT[0], TEMP[0]"));
    }

    #[test]
    fn synthesizes_ffp_transformed_and_textured_shaders() {
        let vs = synthesize_ffp_vs(FfpVsKey {
            is_transformed: true,
            has_color0: true,
            has_color1: false,
            texcoord_mask: 1,
        });
        assert!(vs.tgsi.contains("MAD TEMP[0].xy, IN[0].xyyy, CONST[0][0].xyyy, CONST[0][0].zwww"));
        assert!(vs.tgsi.contains("DCL OUT[2], GENERIC[2]"));

        let mut stages = [FfpTexStageKey::default(); 4];
        stages[0] = FfpTexStageKey {
            color_op: D3DTOP_MODULATE as u8,
            color_arg1: D3DTA_TEXTURE as u8,
            color_arg2: D3DTA_DIFFUSE as u8,
            alpha_op: D3DTOP_MODULATE as u8,
            alpha_arg1: D3DTA_TEXTURE as u8,
            alpha_arg2: D3DTA_DIFFUSE as u8,
            has_texture: true,
            texcoord_index: 0,
        };
        let ps = synthesize_ffp_ps(FfpPsKey {
            stages,
            alpha_test_func: 5, // GREATER
        });
        assert_eq!(ps.used_samplers, 1);
        assert!(ps.tgsi.contains("TEX TEMP[1], IN[1], SAMP[0], 2D"));
        assert!(ps.tgsi.contains("KILL_IF"));
    }
}
