use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct ExrExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub compression: Option<String>,
    pub channels: Vec<String>,
    pub attributes: BTreeMap<String, String>,
}

fn read_cstr<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    let start = *pos;
    let rel_nul = bytes.get(start..)?.iter().position(|&b| b == 0)?;
    let s = std::str::from_utf8(&bytes[start..start + rel_nul]).ok()?;
    *pos = start + rel_nul + 1;
    Some(s)
}

/// Pure-Rust OpenEXR header parser (reads only the header bytes, zero pixel decode).
pub fn parse_exr_file(path: &Path) -> Option<ExrExtracted> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);

    if buf.len() < 12 || u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) != 0x0131_2F76 {
        return None;
    }

    let mut out = ExrExtracted::default();
    let version = buf[4];
    let flags = buf[5];
    out.attributes.insert("exrVersion".to_string(), version.to_string());
    if (flags & 0x02) != 0 {
        out.attributes.insert("tiled".to_string(), "true".to_string());
    }
    if (flags & 0x10) != 0 {
        out.attributes.insert("multipart".to_string(), "true".to_string());
    }

    let mut pos = 8usize;
    while pos < buf.len() {
        if buf[pos] == 0 {
            break; // End of header
        }
        let name = read_cstr(&buf, &mut pos)?.to_string();
        let attr_type = read_cstr(&buf, &mut pos)?.to_string();
        if pos + 4 > buf.len() {
            break;
        }
        let size = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        if pos + size > buf.len() {
            break;
        }
        let data = &buf[pos..pos + size];
        pos += size;

        let formatted = match attr_type.as_str() {
            "string" => String::from_utf8_lossy(data).to_string(),
            "int" if data.len() == 4 => {
                i32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string()
            }
            "float" if data.len() == 4 => {
                format!("{:.4}", f32::from_le_bytes([data[0], data[1], data[2], data[3]]))
            }
            "double" if data.len() == 8 => {
                format!(
                    "{:.4}",
                    f64::from_le_bytes([
                        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]
                    ])
                )
            }
            "compression" if !data.is_empty() => {
                let comp = match data[0] {
                    0 => "None",
                    1 => "RLE",
                    2 => "ZIPS (1-line ZIP)",
                    3 => "ZIP (16-line ZIP)",
                    4 => "PIZ",
                    5 => "PXR24",
                    6 => "B44",
                    7 => "B44A",
                    8 => "DWAA",
                    9 => "DWAB",
                    other => {
                        out.compression = Some(format!("Unknown ({other})"));
                        ""
                    }
                };
                if !comp.is_empty() {
                    out.compression = Some(comp.to_string());
                    comp.to_string()
                } else {
                    format!("Unknown ({})", data[0])
                }
            }
            "lineOrder" if !data.is_empty() => match data[0] {
                0 => "Increasing Y",
                1 => "Decreasing Y",
                2 => "Random Y",
                _ => "Unknown",
            }
            .to_string(),
            "box2i" if data.len() == 16 => {
                let x_min = i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let y_min = i32::from_le_bytes([data[4], data[5], data[6], data[7]]);
                let x_max = i32::from_le_bytes([data[8], data[9], data[10], data[11]]);
                let y_max = i32::from_le_bytes([data[12], data[13], data[14], data[15]]);
                let w = (x_max - x_min + 1).max(0) as u32;
                let h = (y_max - y_min + 1).max(0) as u32;
                if name == "dataWindow" || (name == "displayWindow" && out.width.is_none()) {
                    out.width = Some(w);
                    out.height = Some(h);
                }
                format!("({x_min}, {y_min}) - ({x_max}, {y_max}) [{w}x{h}]")
            }
            "chlist" => {
                let mut cpos = 0usize;
                let mut chs = Vec::new();
                while cpos < data.len() && data[cpos] != 0 {
                    if let Some(cname) = read_cstr(data, &mut cpos) {
                        if cpos + 16 <= data.len() {
                            let ptype = match i32::from_le_bytes([
                                data[cpos],
                                data[cpos + 1],
                                data[cpos + 2],
                                data[cpos + 3],
                            ]) {
                                0 => "UINT",
                                1 => "HALF",
                                2 => "FLOAT",
                                _ => "?",
                            };
                            chs.push(format!("{cname} ({ptype})"));
                            cpos += 16;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                out.channels = chs.clone();
                chs.join(", ")
            }
            "v2f" if data.len() == 8 => {
                let a = f32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let b = f32::from_le_bytes([data[4], data[5], data[6], data[7]]);
                format!("({a:.4}, {b:.4})")
            }
            "v3f" if data.len() == 12 => {
                let a = f32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let b = f32::from_le_bytes([data[4], data[5], data[6], data[7]]);
                let c = f32::from_le_bytes([data[8], data[9], data[10], data[11]]);
                format!("({a:.4}, {b:.4}, {c:.4})")
            }
            "rational" if data.len() == 8 => {
                let num = i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let den = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
                if den > 0 {
                    format!("{num}/{den} ({:.3})", num as f64 / den as f64)
                } else {
                    format!("{num}/{den}")
                }
            }
            "timecode" if data.len() == 8 => {
                let tf = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let frames = (tf & 0xF) + ((tf >> 4) & 0x3) * 10;
                let secs = ((tf >> 8) & 0xF) + ((tf >> 12) & 0x7) * 10;
                let mins = ((tf >> 16) & 0xF) + ((tf >> 20) & 0x7) * 10;
                let hrs = ((tf >> 24) & 0xF) + ((tf >> 28) & 0x3) * 10;
                format!("{hrs:02}:{mins:02}:{secs:02}:{frames:02}")
            }
            _ => format!("<{attr_type}, {size} B>"),
        };

        out.attributes.insert(name, formatted);
    }

    Some(out)
}

#[derive(Debug, Clone, Default)]
pub struct GlbExtracted {
    pub generator: Option<String>,
    pub version: Option<String>,
    pub copyright: Option<String>,
    pub summary: BTreeMap<String, String>,
    pub json_root: Option<Value>,
}

/// Pure-Rust GLB / glTF metadata reader (extracts only the JSON chunk, skips binary buffers).
pub fn parse_glb_or_gltf_file(path: &Path) -> Option<GlbExtracted> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let json_bytes = if ext == "glb" {
        let mut f = File::open(path).ok()?;
        let mut hdr = [0u8; 20];
        f.read_exact(&mut hdr).ok()?;
        if &hdr[0..4] != b"glTF" {
            return None;
        }
        let chunk_len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
        let chunk_type = &hdr[16..20];
        if chunk_type != b"JSON" || chunk_len > 16 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; chunk_len];
        f.read_exact(&mut buf).ok()?;
        buf
    } else if ext == "gltf" {
        let bytes = std::fs::read(path).ok()?;
        if bytes.len() > 16 * 1024 * 1024 {
            return None;
        }
        bytes
    } else {
        return None;
    };

    let root: Value = serde_json::from_slice(&json_bytes).ok()?;
    let mut out = GlbExtracted::default();

    if let Some(asset) = root.get("asset").and_then(|v| v.as_object()) {
        out.generator = asset
            .get("generator")
            .and_then(|v| v.as_str())
            .map(String::from);
        out.version = asset
            .get("version")
            .and_then(|v| v.as_str())
            .map(String::from);
        out.copyright = asset
            .get("copyright")
            .and_then(|v| v.as_str())
            .map(String::from);
        if let Some(ref g) = out.generator {
            out.summary.insert("Generator".to_string(), g.clone());
        }
        if let Some(ref v) = out.version {
            out.summary.insert("glTF Version".to_string(), v.clone());
        }
        if let Some(ref c) = out.copyright {
            out.summary.insert("Copyright".to_string(), c.clone());
        }
    }

    for (key, label) in [
        ("scenes", "Scenes"),
        ("nodes", "Nodes"),
        ("meshes", "Meshes"),
        ("materials", "Materials"),
        ("textures", "Textures"),
        ("images", "Embedded Images"),
        ("animations", "Animations"),
        ("cameras", "Cameras"),
    ] {
        if let Some(arr) = root.get(key).and_then(|v| v.as_array()) {
            if !arr.is_empty() {
                out.summary.insert(label.to_string(), arr.len().to_string());
            }
        }
    }

    out.json_root = Some(root);
    Some(out)
}
