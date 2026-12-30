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
    for dll in [
        r"C:\Windows\System32\dwmcore.dll",
        r"C:\Windows\System32\d2d1.dll",
        r"C:\Windows\System32\d3d11.dll",
    ] {
        let blobs = extract_dxbc_blobs(dll);
        for (i, blob) in blobs.iter().enumerate() {
            match translate_dxbc_to_tgsi(blob) {
                Ok(sh) => {
                    let lines: Vec<&str> = sh.tgsi_text.lines().collect();
                    let mut seen_io = BTreeSet::new();
                    for (li, &line) in lines.iter().enumerate() {
                        if line.starts_with("DCL IN[") || line.starts_with("DCL OUT[") {
                            let key = line.split(',').next().unwrap_or(line);
                            assert!(
                                seen_io.insert(key.to_string()),
                                "{dll} shader#{i} emitted duplicate IO decl `{line}`"
                            );
                        }
                        if line.trim() == "0: END" {
                            assert_eq!(
                                li,
                                lines.len() - 1,
                                "{dll} shader#{i} emitted premature END at line {li}/{}\n{}",
                                lines.len(),
                                sh.tgsi_text
                            );
                        }
                        if line.contains("TEMP[ADDR[0].x+") {
                            assert!(
                                line.contains("]("),
                                "{dll} shader#{i} missing (array_id) on indirect TEMP: `{line}`"
                            );
                        }
                    }
                }
                Err(ShaderTranslateError::UnsupportedProgramType(0xFFF0)) => {}
                Err(e) => panic!("{dll} shader#{i} failed translation: {e:?}"),
            }
        }
    }
}
