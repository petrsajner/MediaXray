use flate2::read::ZlibDecoder;
use std::collections::BTreeMap;
use std::io::Read;

pub const PNG_SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Debug, Clone, Default)]
pub struct PngExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bit_depth: Option<u8>,
    pub color_type: Option<String>,
    pub text_chunks: BTreeMap<String, String>,
    pub xmp_xml: Option<String>,
    pub exif_raw: Option<Vec<u8>>,
    pub c2pa_raw: Option<Vec<u8>>,
    pub color_chunks: Vec<String>,
    pub trailing_bytes: usize,
    pub chunk_summary: Vec<String>,
}

fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    let mut dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    // Cap at 16 MB for safety
    let mut limited = dec.by_ref().take(16 * 1024 * 1024);
    limited.read_to_end(&mut out).ok()?;
    Some(out)
}

fn decode_latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

pub fn parse_png_bytes(bytes: &[u8]) -> Option<PngExtracted> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIG {
        return None;
    }
    let mut out = PngExtracted::default();
    let mut off = 8usize;

    while off + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as usize;
        let kind = std::str::from_utf8(&bytes[off + 4..off + 8]).unwrap_or("????");
        let data_start = off + 8;
        let data_end = data_start.saturating_add(len);
        let chunk_end = data_end.saturating_add(4);
        if chunk_end > bytes.len() {
            break;
        }
        let data = &bytes[data_start..data_end];

        if kind != "IDAT" {
            out.chunk_summary.push(format!("{kind} ({len} B)"));
        }

        match kind {
            "IHDR" if data.len() >= 13 => {
                out.width = Some(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
                out.height = Some(u32::from_be_bytes([data[4], data[5], data[6], data[7]]));
                out.bit_depth = Some(data[8]);
                out.color_type = Some(
                    match data[9] {
                        0 => "Grayscale",
                        2 => "RGB",
                        3 => "Indexed",
                        4 => "Grayscale+Alpha",
                        6 => "RGBA",
                        _ => "Unknown",
                    }
                    .to_string(),
                );
            }
            "tEXt" => {
                if let Some(nul) = data.iter().position(|&b| b == 0) {
                    let key = decode_latin1(&data[..nul]);
                    let val = decode_latin1(&data[nul + 1..]);
                    if key == "XML:com.adobe.xmp" {
                        out.xmp_xml = Some(val);
                    } else {
                        out.text_chunks.insert(key, val);
                    }
                }
            }
            "zTXt" => {
                if let Some(nul) = data.iter().position(|&b| b == 0) {
                    let key = decode_latin1(&data[..nul]);
                    if data.get(nul + 1) == Some(&0) {
                        if let Some(inflated) = inflate_zlib(&data[nul + 2..]) {
                            let val = decode_latin1(&inflated);
                            if key == "XML:com.adobe.xmp" {
                                out.xmp_xml = Some(val);
                            } else {
                                out.text_chunks.insert(key, val);
                            }
                        }
                    }
                }
            }
            "iTXt" => {
                if let Some(nul1) = data.iter().position(|&b| b == 0) {
                    let key = String::from_utf8_lossy(&data[..nul1]).to_string();
                    if nul1 + 3 <= data.len() {
                        let comp_flag = data[nul1 + 1];
                        let rest = &data[nul1 + 3..];
                        if let Some(nul2) = rest.iter().position(|&b| b == 0) {
                            let rest2 = &rest[nul2 + 1..];
                            if let Some(nul3) = rest2.iter().position(|&b| b == 0) {
                                let text_bytes = &rest2[nul3 + 1..];
                                let decoded = if comp_flag == 1 {
                                    inflate_zlib(text_bytes)
                                        .map(|v| String::from_utf8_lossy(&v).to_string())
                                        .unwrap_or_default()
                                } else {
                                    String::from_utf8_lossy(text_bytes).to_string()
                                };
                                if key == "XML:com.adobe.xmp" {
                                    out.xmp_xml = Some(decoded);
                                } else {
                                    out.text_chunks.insert(key, decoded);
                                }
                            }
                        }
                    }
                }
            }
            "eXIf" => {
                out.exif_raw = Some(data.to_vec());
            }
            "caBX" => {
                out.c2pa_raw = Some(data.to_vec());
            }
            "sRGB" | "iCCP" | "cICP" | "mDCv" | "cLLi" | "gAMA" | "cHRM" => {
                out.color_chunks.push(kind.to_string());
            }
            "IEND" => {
                if chunk_end < bytes.len() {
                    out.trailing_bytes = bytes.len() - chunk_end;
                }
                break;
            }
            _ => {}
        }

        off = chunk_end;
    }

    Some(out)
}
