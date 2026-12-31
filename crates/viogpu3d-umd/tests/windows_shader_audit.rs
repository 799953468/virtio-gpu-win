use std::collections::BTreeSet;
use viogpu3d_umd::dxbc_to_tgsi::{translate_dxbc_to_tgsi, ShaderTranslateError};

fn extract_dxbc_blobs(path: &str) -> Vec<Vec<u8>> {
    let Ok(data) = std::fs::read(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = data[pos..].windows(4).position(|w| w == b"DXBC") {
        let idx = pos + rel;
        pos = idx + 4;
        if idx + 32 > data.len() {
            break;
        }
        let ver = u32::from_le_bytes(data[idx + 20..idx + 24].try_into().unwrap());
        let total_sz = u32::from_le_bytes(data[idx + 24..idx + 28].try_into().unwrap()) as usize;
        let chunk_cnt = u32::from_le_bytes(data[idx + 28..idx + 32].try_into().unwrap()) as usize;
        if ver != 1
            || total_sz < 32
            || total_sz > 2_000_000
            || chunk_cnt == 0
            || chunk_cnt > 32
            || idx + total_sz > data.len()
        {
            continue;
        }
        let blob = &data[idx..idx + total_sz];
        let mut has_shdr = false;
        for ci in 0..chunk_cnt {
            let off_pos = 32 + ci * 4;
            if off_pos + 4 > blob.len() {
                break;
            }
            let coff = u32::from_le_bytes(blob[off_pos..off_pos + 4].try_into().unwrap()) as usize;
            if coff + 8 > blob.len() {
                continue;
            }
            let fcc = &blob[coff..coff + 4];
            let clen = u32::from_le_bytes(blob[coff + 4..coff + 8].try_into().unwrap()) as usize;
            if (fcc == b"SHDR" || fcc == b"SHEX") && coff + 8 + clen <= blob.len() {
                has_shdr = true;
                break;
            }
        }
        if has_shdr {
            out.push(blob.to_vec());
            pos = idx + total_sz;
        }
    }
    out
}

#[test]
fn audit_real_windows_dwm_and_d2d_shaders() {
    let valid_semantics: BTreeSet<&str> = [
        "POSITION", "COLOR", "BCOLOR", "FOG", "PSIZE", "GENERIC", "NORMAL", "FACE",
        "EDGEFLAG", "PRIM_ID", "INSTANCEID", "VERTEXID", "STENCIL", "CLIPDIST",
        "CLIPVERTEX", "GRID_SIZE", "BLOCK_ID", "BLOCK_SIZE", "THREAD_ID", "TEXCOORD",
        "PCOORD", "VIEWPORT_INDEX", "LAYER", "CULLDIST", "SAMPLEID", "SAMPLEPOS",
        "SAMPLEMASK", "INVOCATIONID", "VERTEXID_NOBASE", "BASEVERTEX", "PATCH",
        "TESSCOORD", "TESSOUTER", "TESSINNER", "VERTICESIN", "HELPER_INVOCATION",
        "BASEINSTANCE", "DRAWID", "WORK_DIM",
    ]
    .into_iter()
    .collect();
    let valid_textures: BTreeSet<&str> = [
        "BUFFER", "1D", "2D", "3D", "CUBE", "RECT", "SHADOW1D", "SHADOW2D",
        "SHADOWRECT", "1D_ARRAY", "2D_ARRAY", "SHADOW1D_ARRAY", "SHADOW2D_ARRAY",
        "SHADOWCUBE", "2D_MSAA", "2D_ARRAY_MSAA", "CUBEARRAY", "SHADOWCUBEARRAY",
    ]
    .into_iter()
    .collect();
    let valid_ops: BTreeSet<&str> = [
        "ARL", "MOV", "LIT", "RCP", "RSQ", "EXP", "LOG", "MUL", "ADD", "DP3", "DP4",
        "DST", "MIN", "MAX", "SLT", "SGE", "MAD", "LRP", "SQRT", "FRC", "FLR", "ROUND",
        "EX2", "LG2", "POW", "COS", "DDX", "DDY", "KILL", "PK2H", "PK2US", "PK4B",
        "PK4UB", "SEQ", "SGT", "SIN", "SLE", "SNE", "TEX", "TXD", "TXP", "UP2H",
        "UP2US", "UP4B", "UP4UB", "ARR", "CAL", "RET", "SSG", "CMP", "TXB", "DIV",
        "DP2", "TXL", "BRK", "IF", "UIF", "ELSE", "ENDIF", "DDX_FINE", "DDY_FINE",
        "CEIL", "I2F", "NOT", "TRUNC", "SHL", "AND", "OR", "MOD", "XOR", "TXF", "TXQ",
        "CONT", "EMIT", "ENDPRIM", "BGNLOOP", "BGNSUB", "ENDLOOP", "ENDSUB", "NOP",
        "FSEQ", "FSGE", "FSLT", "FSNE", "MEMBAR", "KILL_IF", "END", "F2I", "IDIV",
        "IMAX", "IMIN", "INEG", "ISGE", "ISHR", "ISLT", "F2U", "U2F", "UADD", "UDIV",
        "UMAD", "UMAX", "UMIN", "UMOD", "UMUL", "USEQ", "USGE", "USHR", "USLT", "USNE",
        "SWITCH", "CASE", "DEFAULT", "ENDSWITCH", "SAMPLE", "SAMPLE_I", "SAMPLE_I_MS",
        "SAMPLE_B", "SAMPLE_C", "SAMPLE_C_LZ", "SAMPLE_D", "SAMPLE_L", "GATHER4",
        "SVIEWINFO", "SAMPLE_POS", "SAMPLE_INFO", "UARL", "UCMP", "IABS", "ISSG",
        "LOAD", "STORE", "BARRIER", "ATOMUADD", "ATOMXCHG", "ATOMCAS", "ATOMAND",
        "ATOMOR", "ATOMXOR", "ATOMUMIN", "ATOMUMAX", "ATOMIMIN", "ATOMIMAX",
        "FMA", "BFI", "BFE", "IBFE", "UBFE", "BREV", "POPC", "LSB", "IMSB", "UMSB",
        "UMUL_HI", "IMUL_HI", "RESQ", "I64SLT", "U64SLT",
    ]
    .into_iter()
    .collect();

    let mut total_shaders = 0usize;
    let mut errors: Vec<String> = Vec::new();

    for dll in [
        r"C:\Windows\System32\dwmcore.dll",
        r"C:\Windows\System32\d2d1.dll",
        r"C:\Windows\System32\dcomp.dll",
        r"C:\Windows\System32\dxgi.dll",
        r"C:\Windows\System32\d3d11.dll",
        r"C:\Windows\System32\Windows.UI.Xaml.dll",
    ] {
        let blobs = extract_dxbc_blobs(dll);
        let mut dll_err_count = 0usize;
        for (i, blob) in blobs.iter().enumerate() {
            match translate_dxbc_to_tgsi(blob) {
                Ok(sh) => {
                    total_shaders += 1;
                    let lines: Vec<&str> = sh.tgsi_text.lines().collect();
                    let mut seen_io = BTreeSet::new();
                    let mut decl_temps: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_in: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_out: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_samp: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_sv: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_addr: BTreeSet<u32> = BTreeSet::new();
                    let mut decl_consts: std::collections::BTreeMap<u32, u32> =
                        std::collections::BTreeMap::new();
                    let mut imm_count = 0u32;
                    let mut est_tokens = 2u32; // header + processor

                    for (li, &line) in lines.iter().enumerate() {
                        let t = line.trim();
                        if t.is_empty() || matches!(t, "VERT" | "FRAG" | "GEOM" | "COMP" | "TESS_CTRL" | "TESS_EVAL") {
                            continue;
                        }
                        if t.starts_with("PROPERTY ") {
                            est_tokens += 2;
                            continue;
                        }
                        if t.starts_with("IMM[") {
                            imm_count += 1;
                            est_tokens += 5;
                            continue;
                        }
                        if t.starts_with("DCL ") {
                            est_tokens += 4;
                            let rest = &t[4..];
                            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
                            let reg = parts[0];
                            if reg.starts_with("IN[") || reg.starts_with("OUT[") {
                                if !seen_io.insert(reg.to_string()) {
                                    errors.push(format!("{dll}#{i} L{li}: dup IO `{t}`"));
                                    dll_err_count += 1;
                                }
                                let idx_opt = if let Some(after) = reg.split("][").nth(1) {
                                    after.split(']').next().and_then(|s| s.parse::<u32>().ok())
                                } else {
                                    reg.split('[').nth(1).and_then(|s| s.split(']').next()).and_then(|s| s.parse::<u32>().ok())
                                };
                                if let Some(idx) = idx_opt {
                                    if reg.starts_with("IN[") { decl_in.insert(idx); } else { decl_out.insert(idx); }
                                }
                                if parts.len() >= 2 {
                                    let sem = parts[1].split('[').next().unwrap_or(parts[1]);
                                    if !valid_semantics.contains(sem) {
                                        errors.push(format!("{dll}#{i} L{li}: invalid semantic `{sem}` in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            } else if reg.starts_with("SV[") {
                                if let Some(idx) = reg[3..].split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                    decl_sv.insert(idx);
                                }
                                if parts.len() >= 2 {
                                    let sem = parts[1].split('[').next().unwrap_or(parts[1]);
                                    if !valid_semantics.contains(sem) {
                                        errors.push(format!("{dll}#{i} L{li}: invalid SV semantic `{sem}` in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            } else if reg.starts_with("TEMP[") {
                                let inner = reg[5..].split(']').next().unwrap_or("");
                                if let Some((a, b)) = inner.split_once("..") {
                                    if let (Ok(s), Ok(e)) = (a.parse::<u32>(), b.parse::<u32>()) {
                                        for k in s..=e {
                                            if !decl_temps.insert(k) {
                                                errors.push(format!("{dll}#{i} L{li}: duplicate TEMP[{k}] in `{t}`"));
                                                dll_err_count += 1;
                                            }
                                        }
                                    }
                                } else if let Ok(k) = inner.parse::<u32>() {
                                    if !decl_temps.insert(k) {
                                        errors.push(format!("{dll}#{i} L{li}: duplicate TEMP[{k}] in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            } else if reg.starts_with("SAMP[") {
                                if let Ok(k) = reg[5..].split(']').next().unwrap_or("").parse::<u32>() {
                                    decl_samp.insert(k);
                                }
                            } else if reg.starts_with("SVIEW[") {
                                if parts.len() >= 2 && !valid_textures.contains(parts[1]) {
                                    errors.push(format!("{dll}#{i} L{li}: invalid SVIEW target `{}` in `{t}`", parts[1]));
                                    dll_err_count += 1;
                                }
                            } else if reg.starts_with("ADDR[") {
                                if let Ok(k) = reg[5..].split(']').next().unwrap_or("").parse::<u32>() {
                                    decl_addr.insert(k);
                                }
                            } else if reg.starts_with("CONST[") {
                                // DCL CONST[1][0..N]
                                let after = &reg[6..];
                                if let Some((dim_s, rest2)) = after.split_once("][") {
                                    if let Ok(dim) = dim_s.parse::<u32>() {
                                        let range = rest2.split(']').next().unwrap_or("");
                                        let max_idx = if let Some((_, b)) = range.split_once("..") {
                                            b.parse::<u32>().unwrap_or(0)
                                        } else {
                                            range.parse::<u32>().unwrap_or(0)
                                        };
                                        decl_consts.insert(dim, max_idx);
                                    }
                                }
                            }
                            continue;
                        }

                        // Instruction line
                        let inst_part = if let Some((_, after)) = t.split_once(':') {
                            after.trim()
                        } else {
                            t
                        };
                        let op_full = inst_part.split_whitespace().next().unwrap_or("");
                        let op_base = op_full.strip_suffix("_SAT").unwrap_or(op_full);
                        if !valid_ops.contains(op_base) {
                            errors.push(format!("{dll}#{i} L{li}: INVALID OPCODE `{op_full}` in `{t}`"));
                            dll_err_count += 1;
                        }
                        // Verify integer/bitwise TGSI ops never carry float-sign `-` or `|`
                        // source modifiers (which `vrend_shader.c` miscompiles as float sign-bit flip).
                        if matches!(
                            op_base,
                            "UADD"
                                | "UMUL"
                                | "UMUL_HI"
                                | "IMUL_HI"
                                | "UMAD"
                                | "UDIV"
                                | "IDIV"
                                | "UMOD"
                                | "IMIN"
                                | "IMAX"
                                | "UMIN"
                                | "UMAX"
                                | "USEQ"
                                | "USNE"
                                | "ISLT"
                                | "ISGE"
                                | "USLT"
                                | "USGE"
                                | "AND"
                                | "OR"
                                | "XOR"
                                | "SHL"
                                | "ISHR"
                                | "USHR"
                                | "IBFE"
                                | "UBFE"
                                | "BFI"
                        ) {
                            for operand in inst_part.split(',').skip(1) {
                                let o = operand.trim();
                                if o.starts_with('-') || o.starts_with('|') {
                                    errors.push(format!(
                                        "{dll}#{i} L{li}: FLOAT MODIFIER ON INT OP `{t}`"
                                    ));
                                    dll_err_count += 1;
                                }
                            }
                        }
                        if t == "0: END" && li != lines.len() - 1 {
                            errors.push(format!("{dll}#{i} L{li}: premature END"));
                            dll_err_count += 1;
                        }

                        // Estimate exact TGSI tokens for this instruction (1 + ~2 per operand + 1 for tex)
                        let commas = inst_part.matches(',').count() as u32;
                        let ops_cnt = if inst_part.contains(' ') { commas + 1 } else { 0 };
                        est_tokens += 1 + ops_cnt * 2 + if inst_part.contains("ADDR[") { 2 } else { 0 } + if inst_part.contains("CONST[") { 2 } else { 0 };

                        // Check TEMP/CONST/SAMP/IN/OUT/ADDR/IMM references
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("TEMP[") {
                            let rest = &scan[pos + 5..];
                            if rest.starts_with("ADDR[") {
                                if !rest.contains("](") {
                                    errors.push(format!("{dll}#{i} L{li}: missing (array_id) in `{t}`"));
                                    dll_err_count += 1;
                                }
                            } else if let Some(idx) = rest.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                if !decl_temps.contains(&idx) {
                                    errors.push(format!("{dll}#{i} L{li}: UNDECLARED TEMP[{idx}] in `{t}`"));
                                    dll_err_count += 1;
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("CONST[") {
                            let rest = &scan[pos + 6..];
                            if let Some((dim_s, rest2)) = rest.split_once("][") {
                                if let Ok(dim) = dim_s.parse::<u32>() {
                                    if !decl_consts.contains_key(&dim) {
                                        errors.push(format!("{dll}#{i} L{li}: UNDECLARED CONST[{dim}] in `{t}`"));
                                        dll_err_count += 1;
                                    } else if !rest2.starts_with("ADDR[") {
                                        if let Some(idx) = rest2.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                            if idx > decl_consts[&dim] {
                                                errors.push(format!("{dll}#{i} L{li}: CONST[{dim}][{idx}] > declared max {} in `{t}`", decl_consts[&dim]));
                                                dll_err_count += 1;
                                            }
                                        }
                                    }
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("SAMP[") {
                            let rest = &scan[pos + 5..];
                            if let Some(idx) = rest.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                if !decl_samp.contains(&idx) {
                                    errors.push(format!("{dll}#{i} L{li}: UNDECLARED SAMP[{idx}] in `{t}`"));
                                    dll_err_count += 1;
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("IMM[") {
                            let rest = &scan[pos + 4..];
                            if let Some(idx) = rest.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                if idx >= imm_count {
                                    errors.push(format!("{dll}#{i} L{li}: UNDECLARED IMM[{idx}] (>= {imm_count}) in `{t}`"));
                                    dll_err_count += 1;
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("IN[") {
                            let is_word = pos == 0 || !scan.as_bytes()[pos - 1].is_ascii_alphanumeric();
                            let rest = &scan[pos + 3..];
                            if is_word {
                                // Handle 2D `IN[vert][attr]` (TCS/TES/GS) where the declared index is the 2nd bracket.
                                let after_first = rest.split_once(']').map(|(_, r)| r).unwrap_or("");
                                let idx_opt = if let Some(dim2) = after_first.strip_prefix('[') {
                                    dim2.split(']').next().and_then(|s| s.parse::<u32>().ok())
                                } else {
                                    rest.split(']').next().and_then(|s| s.parse::<u32>().ok())
                                };
                                if let Some(idx) = idx_opt {
                                    if !decl_in.contains(&idx) {
                                        errors.push(format!("{dll}#{i} L{li}: UNDECLARED IN[{idx}] in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("OUT[") {
                            let is_word = pos == 0 || !scan.as_bytes()[pos - 1].is_ascii_alphanumeric();
                            let rest = &scan[pos + 4..];
                            if is_word {
                                if let Some(idx) = rest.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                    if !decl_out.contains(&idx) {
                                        errors.push(format!("{dll}#{i} L{li}: UNDECLARED OUT[{idx}] in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            }
                            scan = rest;
                        }
                        let mut scan = inst_part;
                        while let Some(pos) = scan.find("SV[") {
                            let is_word = pos == 0 || !scan.as_bytes()[pos - 1].is_ascii_alphanumeric();
                            let rest = &scan[pos + 3..];
                            if is_word {
                                if let Some(idx) = rest.split(']').next().and_then(|s| s.parse::<u32>().ok()) {
                                    if !decl_sv.contains(&idx) {
                                        errors.push(format!("{dll}#{i} L{li}: UNDECLARED SV[{idx}] in `{t}`"));
                                        dll_err_count += 1;
                                    }
                                }
                            }
                            scan = rest;
                        }
                        if inst_part.contains("ADDR[0]") && !decl_addr.contains(&0) {
                            errors.push(format!("{dll}#{i} L{li}: UNDECLARED ADDR[0] in `{t}`"));
                            dll_err_count += 1;
                        }
                    }

                    if est_tokens > sh.num_tokens + 10 {
                        errors.push(format!(
                            "{dll}#{i}: TOKEN OVERFLOW! est_tokens={est_tokens} > num_tokens+10={} (lines={})",
                            sh.num_tokens + 10,
                            lines.len()
                        ));
                        dll_err_count += 1;
                    }
                }
                Err(ShaderTranslateError::UnsupportedProgramType(0xFFF0)) => {}
                Err(e) => {
                    errors.push(format!("{dll}#{i}: translate err {e:?}"));
                    dll_err_count += 1;
                }
            }
        }
        eprintln!("Audited {dll}: {} blobs, {dll_err_count} error(s)", blobs.len());
    }
    eprintln!("Total audited shaders: {total_shaders}, total errors: {}", errors.len());
    for e in errors.iter().take(40) {
        eprintln!("  ERR: {e}");
    }
    assert!(errors.is_empty(), "Found {} TGSI audit errors", errors.len());
}
