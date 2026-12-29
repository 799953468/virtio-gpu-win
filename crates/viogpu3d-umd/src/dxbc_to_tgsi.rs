//! DirectX Bytecode (DXBC SM4/SM5) to Gallium3D TGSI Shader IR Translator.
//!
//! Parses binary DXBC containers (`DXBC` magic, `ISGN`, `OSGN`, `SHDR`/`SHEX` chunks),
//! decodes Shader Model 4.0/5.0 instructions and operands, and emits VirGL-compatible
//! TGSI shader text for `VIRGL_CCMD_CREATE_OBJECT(VIRGL_OBJECT_SHADER)`.

use std::fmt::Write;
use virtio_gpu_proto::format::PipeShaderType;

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
    pub const CONTINUE: u32 = 7;
    pub const CONTINUEC: u32 = 8;
    pub const DERIV_RTX: u32 = 11;
    pub const DERIV_RTY: u32 = 12;
    pub const DISCARD: u32 = 13;
    pub const DIV: u32 = 14;
    pub const DP2: u32 = 15;
    pub const DP3: u32 = 16;
    pub const DP4: u32 = 17;
    pub const ELSE: u32 = 18;
    pub const ENDIF: u32 = 21;
    pub const ENDLOOP: u32 = 22;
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
    pub const LD: u32 = 45;
    pub const LOG: u32 = 47;
    pub const LOOP: u32 = 48;
    pub const LT: u32 = 49;
    pub const MAD: u32 = 50;
    pub const MIN: u32 = 51;
    pub const MAX: u32 = 52;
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
    pub const DCL_GLOBAL_FLAGS: u32 = 106;
    pub const GATHER4: u32 = 109;
    pub const DERIV_RTX_COARSE: u32 = 122;
    pub const DERIV_RTX_FINE: u32 = 123;
    pub const DERIV_RTY_COARSE: u32 = 124;
    pub const DERIV_RTY_FINE: u32 = 125;
    pub const RCP: u32 = 129;
    pub const F32TOF16: u32 = 130;
    pub const F16TOF32: u32 = 131;
    pub const COUNTBITS: u32 = 134;
    pub const FIRSTBIT_HI: u32 = 135;
    pub const FIRSTBIT_LO: u32 = 136;
    pub const BFREV: u32 = 141;
    pub const DCL_THREAD_GROUP: u32 = 155;
    pub const DCL_UAV_TYPED: u32 = 156;
    pub const DCL_UAV_RAW: u32 = 157;
    pub const DCL_UAV_STRUCTURED: u32 = 158;
}

/// Selected SM4/SM5 operand register types (`D3D10_SB_OPERAND_TYPE`).
pub mod sm_reg {
    pub const TEMP: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const OUTPUT: u32 = 2;
    pub const IMMEDIATE32: u32 = 4;
    pub const SAMPLER: u32 = 6;
    pub const RESOURCE: u32 = 7;
    pub const CONSTANT_BUFFER: u32 = 8;
}

/// Translates either a full DXBC container (`b"DXBC"`) or raw SM4/SM5 DWORD token stream into TGSI.
pub fn translate_dxbc_to_tgsi(bytecode: &[u8]) -> Result<TranslatedShader, ShaderTranslateError> {
    if bytecode.len() < 8 {
        return Err(ShaderTranslateError::TooShort);
    }

    let shader_dwords = if &bytecode[0..4] == b"DXBC" {
        extract_dxbc_shader_chunk(bytecode)?
    } else if bytecode.len() % 4 == 0 {
        bytes_to_dwords(bytecode)
    } else {
        return Err(ShaderTranslateError::InvalidMagic);
    };

    translate_sm_tokens(&shader_dwords)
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
        let chunk_off = u32::from_le_bytes(data[off_pos..off_pos + 4].try_into().unwrap()) as usize;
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
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn translate_sm_tokens(tokens: &[u32]) -> Result<TranslatedShader, ShaderTranslateError> {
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
    let mut decls = String::new();
    let mut immediates: Vec<[f32; 4]> = Vec::new();
    let mut body = String::new();

    writeln!(&mut decls, "{header_tag}").ok();
    if stage == PipeShaderType::Fragment {
        writeln!(&mut decls, "PROPERTY FS_COLOR0_WRITES_ALL_CBUFS 1").ok();
    }

    let mut pos = 2usize;
    let mut emitted_ops = 0u32;

    while pos < limit {
        let op_tok = tokens[pos];
        let opcode = op_tok & 0x7ff;
        let sat = (op_tok & (1 << 13)) != 0;
        let sat_suffix = if sat { "_SAT" } else { "" };
        let inst_len = ((op_tok >> 24) & 0x7f) as usize;
        if inst_len == 0 || pos + inst_len > limit {
            break;
        }
        let inst = &tokens[pos..pos + inst_len];
        pos += inst_len;

        // Skip any extended opcode tokens (bit 31 set)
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
            sm_opcode::DCL_GLOBAL_FLAGS | sm_opcode::NOP => {}
            sm_opcode::DCL_TEMPS => {
                if op_idx < inst.len() {
                    let count = inst[op_idx];
                    if count > 0 {
                        writeln!(&mut decls, "DCL TEMP[0..{}]", count - 1).ok();
                    }
                }
            }
            sm_opcode::DCL_INPUT | sm_opcode::DCL_INPUT_PS => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    if stage == PipeShaderType::Fragment {
                        writeln!(&mut decls, "DCL IN[{}], GENERIC[{}], PERSPECTIVE", op.index, op.index).ok();
                    } else {
                        writeln!(&mut decls, "DCL IN[{}]", op.index).ok();
                    }
                }
            }
            sm_opcode::DCL_INPUT_PS_SIV | sm_opcode::DCL_INPUT_PS_SGV => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut decls, "DCL IN[{}], POSITION, LINEAR", op.index).ok();
                }
            }
            sm_opcode::DCL_OUTPUT => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    if stage == PipeShaderType::Fragment {
                        writeln!(&mut decls, "DCL OUT[{}], COLOR[{}]", op.index, op.index).ok();
                    } else if op.index == 0 {
                        writeln!(&mut decls, "DCL OUT[0], POSITION").ok();
                    } else {
                        writeln!(&mut decls, "DCL OUT[{}], GENERIC[{}]", op.index, op.index - 1).ok();
                    }
                }
            }
            sm_opcode::DCL_OUTPUT_SIV | sm_opcode::DCL_OUTPUT_SGV => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    let sem = if stage == PipeShaderType::Vertex {
                        "POSITION"
                    } else {
                        "COLOR[0]"
                    };
                    writeln!(&mut decls, "DCL OUT[{}], {sem}", op.index).ok();
                }
            }
            sm_opcode::DCL_CONSTANT_BUFFER => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    let count = op.secondary_index.max(1);
                    writeln!(&mut decls, "DCL CONST[{}][0..{}]", op.index, count - 1).ok();
                }
            }
            sm_opcode::DCL_SAMPLER => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut decls, "DCL SAMP[{}]", op.index).ok();
                }
            }
            sm_opcode::DCL_RESOURCE => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut decls, "DCL SVIEW[{}], 2D, FLOAT", op.index).ok();
                }
            }
            sm_opcode::DCL_THREAD_GROUP => {
                if op_idx + 2 < inst.len() {
                    writeln!(
                        &mut decls,
                        "PROPERTY CS_FIXED_BLOCK_WIDTH {}\nPROPERTY CS_FIXED_BLOCK_HEIGHT {}\nPROPERTY CS_FIXED_BLOCK_DEPTH {}",
                        inst[op_idx],
                        inst[op_idx + 1],
                        inst[op_idx + 2]
                    )
                    .ok();
                }
            }
            sm_opcode::DCL_UAV_TYPED | sm_opcode::DCL_UAV_RAW | sm_opcode::DCL_UAV_STRUCTURED => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut decls, "DCL BUFFER[{}]", op.index).ok();
                }
            }
            sm_opcode::DCL_INPUT_SGV | sm_opcode::DCL_INPUT_SIV => {
                if let Some((op, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut decls, "DCL IN[{}]", op.index).ok();
                }
            }
            sm_opcode::MOV => {
                emit_unary(&format!("MOV{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::RCP => {
                emit_unary(&format!("RCP{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::RSQ => {
                emit_unary(&format!("RSQ{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::SQRT => {
                emit_unary(&format!("SQRT{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::FRC => {
                emit_unary("FRC", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::EXP => {
                emit_unary(&format!("EX2{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::LOG => {
                emit_unary(&format!("LG2{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_NE => {
                emit_unary("ROUND", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_NI => {
                emit_unary("FLR", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_PI => {
                emit_unary("CEIL", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ROUND_Z => {
                emit_unary("TRUNC", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::INEG => {
                emit_unary("INEG", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::F32TOF16 => {
                emit_unary("F2H", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::F16TOF32 => {
                emit_unary("H2F", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::COUNTBITS => {
                emit_unary("POPC", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::FIRSTBIT_HI => {
                emit_unary("UMSB", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::FIRSTBIT_LO => {
                emit_unary("LSB", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::BFREV => {
                emit_unary("BREV", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DERIV_RTX | sm_opcode::DERIV_RTX_COARSE | sm_opcode::DERIV_RTX_FINE => {
                emit_unary("DDX", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DERIV_RTY | sm_opcode::DERIV_RTY_COARSE | sm_opcode::DERIV_RTY_FINE => {
                emit_unary("DDY", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::SINCOS => {
                if let Some((dst_sin, n1)) = decode_operand(inst, op_idx, &mut immediates) {
                    if let Some((dst_cos, n2)) = decode_operand(inst, n1, &mut immediates) {
                        if let Some((src, _)) = decode_operand(inst, n2, &mut immediates) {
                            writeln!(&mut body, "  0: SIN {}, {}", dst_sin.fmt_dst(), src.fmt_src())
                                .ok();
                            writeln!(&mut body, "  0: COS {}, {}", dst_cos.fmt_dst(), src.fmt_src())
                                .ok();
                            emitted_ops += 2;
                        }
                    }
                }
            }
            sm_opcode::DISCARD => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut body, "  0: KILL_IF -{}", cond.fmt_src()).ok();
                    emitted_ops += 1;
                }
            }
            sm_opcode::ITOF => {
                emit_unary("I2F", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::UTOF => {
                emit_unary("U2F", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::FTOI => {
                emit_unary("F2I", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::FTOU => {
                emit_unary("F2U", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::NOT => {
                emit_unary("NOT", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ADD => {
                emit_binary(&format!("ADD{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::MUL => {
                emit_binary(&format!("MUL{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DIV => {
                emit_binary(&format!("DIV{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DP2 => {
                emit_binary(&format!("DP2{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DP3 => {
                emit_binary(&format!("DP3{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::DP4 => {
                emit_binary(&format!("DP4{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::MIN => {
                emit_binary(&format!("MIN{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::MAX => {
                emit_binary(&format!("MAX{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IADD => {
                emit_binary("UADD", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IMUL | sm_opcode::UMUL => {
                emit_binary("UMUL", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::UDIV => {
                emit_binary("UDIV", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IMIN => {
                emit_binary("IMIN", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IMAX => {
                emit_binary("IMAX", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::UMIN => {
                emit_binary("UMIN", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::UMAX => {
                emit_binary("UMAX", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IEQ => {
                emit_binary("USEQ", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::INE => {
                emit_binary("USNE", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ILT => {
                emit_binary("ISLT", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IGE => {
                emit_binary("ISGE", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ULT => {
                emit_binary("USLT", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::UGE => {
                emit_binary("USGE", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::IMAD | sm_opcode::UMAD => {
                emit_ternary("UMAD", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::AND => {
                emit_binary("AND", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::OR => {
                emit_binary("OR", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::XOR => {
                emit_binary("XOR", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ISHL => {
                emit_binary("SHL", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::ISHR => {
                emit_binary("ISHR", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::USHR => {
                emit_binary("USHR", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::LT => {
                emit_binary("SLT", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::GE => {
                emit_binary("SGE", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::EQ => {
                emit_binary("SEQ", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::NE => {
                emit_binary("SNE", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::MAD => {
                emit_ternary(&format!("MAD{sat_suffix}"), inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::MOVC => {
                emit_ternary("CMP", inst, op_idx, &mut immediates, &mut body);
                emitted_ops += 1;
            }
            sm_opcode::SAMPLE
            | sm_opcode::SAMPLE_L
            | sm_opcode::SAMPLE_B
            | sm_opcode::SAMPLE_C
            | sm_opcode::SAMPLE_C_LZ
            | sm_opcode::SAMPLE_D
            | sm_opcode::GATHER4 => {
                let tgsi_tex = match opcode {
                    sm_opcode::SAMPLE_L => "TXL",
                    sm_opcode::SAMPLE_B => "TXB",
                    sm_opcode::SAMPLE_D => "TXD",
                    sm_opcode::GATHER4 => "TG4",
                    _ => "TEX",
                };
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut immediates) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut immediates) {
                        if let Some((_res, n3)) = decode_operand(inst, n2, &mut immediates) {
                            if let Some((samp, _)) = decode_operand(inst, n3, &mut immediates) {
                                writeln!(
                                    &mut body,
                                    "  0: {tgsi_tex} {}, {}, {}, 2D",
                                    dst.fmt_dst(),
                                    coord.fmt_src(),
                                    samp.fmt_src()
                                )
                                .ok();
                                emitted_ops += 1;
                            }
                        }
                    }
                }
            }
            sm_opcode::RESINFO => {
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut immediates) {
                    if let Some((lod, n2)) = decode_operand(inst, n1, &mut immediates) {
                        if let Some((res, _)) = decode_operand(inst, n2, &mut immediates) {
                            writeln!(
                                &mut body,
                                "  0: TXQ {}, {}, {}, 2D",
                                dst.fmt_dst(),
                                lod.fmt_src(),
                                res.fmt_src()
                            )
                            .ok();
                            emitted_ops += 1;
                        }
                    }
                }
            }
            sm_opcode::LD => {
                // ld dst, coord, resource -> TXF dst, coord, SVIEW[r], 2D
                if let Some((dst, n1)) = decode_operand(inst, op_idx, &mut immediates) {
                    if let Some((coord, n2)) = decode_operand(inst, n1, &mut immediates) {
                        if let Some((res, _)) = decode_operand(inst, n2, &mut immediates) {
                            writeln!(
                                &mut body,
                                "  0: TXF {}, {}, {}, 2D",
                                dst.fmt_dst(),
                                coord.fmt_src(),
                                res.fmt_src()
                            )
                            .ok();
                            emitted_ops += 1;
                        }
                    }
                }
            }
            sm_opcode::IF => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut body, "  0: UIF {}", cond.fmt_src()).ok();
                    emitted_ops += 1;
                }
            }
            sm_opcode::ELSE => {
                writeln!(&mut body, "  0: ELSE").ok();
                emitted_ops += 1;
            }
            sm_opcode::ENDIF => {
                writeln!(&mut body, "  0: ENDIF").ok();
                emitted_ops += 1;
            }
            sm_opcode::LOOP => {
                writeln!(&mut body, "  0: BGNLOOP").ok();
                emitted_ops += 1;
            }
            sm_opcode::ENDLOOP => {
                writeln!(&mut body, "  0: ENDLOOP").ok();
                emitted_ops += 1;
            }
            sm_opcode::BREAK => {
                writeln!(&mut body, "  0: BRK").ok();
                emitted_ops += 1;
            }
            sm_opcode::BREAKC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut body, "  0: UIF {}\n  0: BRK\n  0: ENDIF", cond.fmt_src()).ok();
                    emitted_ops += 3;
                }
            }
            sm_opcode::CONTINUE => {
                writeln!(&mut body, "  0: CONT").ok();
                emitted_ops += 1;
            }
            sm_opcode::CONTINUEC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut body, "  0: UIF {}\n  0: CONT\n  0: ENDIF", cond.fmt_src()).ok();
                    emitted_ops += 3;
                }
            }
            sm_opcode::RETC => {
                if let Some((cond, _)) = decode_operand(inst, op_idx, &mut immediates) {
                    writeln!(&mut body, "  0: UIF {}\n  0: RET\n  0: ENDIF", cond.fmt_src()).ok();
                    emitted_ops += 3;
                }
            }
            sm_opcode::RET => {
                writeln!(&mut body, "  0: END").ok();
                emitted_ops += 1;
            }
            _ => {}
        }
    }

    if !body.contains("END") {
        writeln!(&mut body, "  0: END").ok();
    }

    // Emit IMM declarations between DCLs and instructions
    for (idx, imm) in immediates.iter().enumerate() {
        writeln!(
            &mut decls,
            "IMM[{idx}] FLT32 {{ {:.6}, {:.6}, {:.6}, {:.6} }}",
            imm[0], imm[1], imm[2], imm[3]
        )
        .ok();
    }

    let mut full = decls;
    full.push_str(&body);

    Ok(TranslatedShader {
        stage,
        major_version: major,
        minor_version: minor,
        tgsi_text: full,
        num_tokens: (emitted_ops + 8) * 4,
    })
}

struct DecodedOperand {
    reg_type: u32,
    index: u32,
    secondary_index: u32,
    mask: u8,
    swizzle: [u8; 4],
    is_swizzle: bool,
    negate: bool,
    abs: bool,
}

impl DecodedOperand {
    fn base_name(&self) -> String {
        match self.reg_type {
            sm_reg::TEMP => format!("TEMP[{}]", self.index),
            sm_reg::INPUT => format!("IN[{}]", self.index),
            sm_reg::OUTPUT => format!("OUT[{}]", self.index),
            sm_reg::IMMEDIATE32 => format!("IMM[{}]", self.index),
            sm_reg::SAMPLER => format!("SAMP[{}]", self.index),
            sm_reg::RESOURCE => format!("SVIEW[{}]", self.index),
            sm_reg::CONSTANT_BUFFER => format!("CONST[{}][{}]", self.index, self.secondary_index),
            other => format!("TEMP[{other}]"),
        }
    }

    fn fmt_dst(&self) -> String {
        let mut s = self.base_name();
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

    fn fmt_src(&self) -> String {
        let mut core = self.base_name();
        if self.is_swizzle && self.swizzle != [0, 1, 2, 3] {
            const CH: [char; 4] = ['x', 'y', 'z', 'w'];
            core.push('.');
            for &c in &self.swizzle {
                core.push(CH[(c & 3) as usize]);
            }
        }
        if self.abs {
            core = format!("|{core}|");
        }
        if self.negate {
            core = format!("-{core}");
        }
        core
    }
}

fn decode_operand(
    inst: &[u32],
    mut idx: usize,
    immediates: &mut Vec<[f32; 4]>,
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
    if extended && idx < inst.len() {
        let ext = inst[idx];
        idx += 1;
        let mod_bits = (ext >> 6) & 0x3;
        negate = (mod_bits & 1) != 0;
        abs = (mod_bits & 2) != 0;
    }

    if reg_type == sm_reg::IMMEDIATE32 {
        let vals = if num_comp == 2 && idx + 4 <= inst.len() {
            let v = [
                f32::from_bits(inst[idx]),
                f32::from_bits(inst[idx + 1]),
                f32::from_bits(inst[idx + 2]),
                f32::from_bits(inst[idx + 3]),
            ];
            idx += 4;
            v
        } else if idx < inst.len() {
            let f = f32::from_bits(inst[idx]);
            idx += 1;
            [f, f, f, f]
        } else {
            return None;
        };
        let imm_idx = immediates.len() as u32;
        immediates.push(vals);
        return Some((
            DecodedOperand {
                reg_type,
                index: imm_idx,
                secondary_index: 0,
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
    if index_dim >= 1 && idx < inst.len() {
        index = inst[idx];
        idx += 1;
    }
    if index_dim >= 2 && idx < inst.len() {
        secondary_index = inst[idx];
        idx += 1;
    }

    Some((
        DecodedOperand {
            reg_type,
            index,
            secondary_index,
            mask,
            swizzle,
            is_swizzle,
            negate,
            abs,
        },
        idx,
    ))
}

fn emit_unary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    imms: &mut Vec<[f32; 4]>,
    body: &mut String,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, imms) {
        if let Some((src0, _)) = decode_operand(inst, n1, imms) {
            writeln!(body, "  0: {op_name} {}, {}", dst.fmt_dst(), src0.fmt_src()).ok();
        }
    }
}

fn emit_binary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    imms: &mut Vec<[f32; 4]>,
    body: &mut String,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, imms) {
        if let Some((src0, n2)) = decode_operand(inst, n1, imms) {
            if let Some((src1, _)) = decode_operand(inst, n2, imms) {
                writeln!(
                    body,
                    "  0: {op_name} {}, {}, {}",
                    dst.fmt_dst(),
                    src0.fmt_src(),
                    src1.fmt_src()
                )
                .ok();
            }
        }
    }
}

fn emit_ternary(
    op_name: &str,
    inst: &[u32],
    op_idx: usize,
    imms: &mut Vec<[f32; 4]>,
    body: &mut String,
) {
    if let Some((dst, n1)) = decode_operand(inst, op_idx, imms) {
        if let Some((src0, n2)) = decode_operand(inst, n1, imms) {
            if let Some((src1, n3)) = decode_operand(inst, n2, imms) {
                if let Some((src2, _)) = decode_operand(inst, n3, imms) {
                    writeln!(
                        body,
                        "  0: {op_name} {}, {}, {}, {}",
                        dst.fmt_dst(),
                        src0.fmt_src(),
                        src1.fmt_src(),
                        src2.fmt_src()
                    )
                    .ok();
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
