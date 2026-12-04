use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

static SVG_RE_XMP: OnceLock<Regex> = OnceLock::new();
static SVG_RE_TAG: OnceLock<Regex> = OnceLock::new();
static SVG_RE_W: OnceLock<Regex> = OnceLock::new();
static SVG_RE_H: OnceLock<Regex> = OnceLock::new();
static SVG_RE_VB: OnceLock<Regex> = OnceLock::new();
static SVG_RE_TITLE: OnceLock<Regex> = OnceLock::new();
static SVG_RE_DESC: OnceLock<Regex> = OnceLock::new();

#[derive(Debug, Clone, Default)]
pub struct WebpExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub has_alpha: bool,
    pub animated: bool,
    pub exif_raw: Option<Vec<u8>>,
    pub xmp_xml: Option<String>,
    pub extra_chunks: Vec<String>,
}

pub fn parse_webp_bytes(bytes: &[u8]) -> Option<WebpExtracted> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut out = WebpExtracted::default();
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let fourcc = std::str::from_utf8(&bytes[off..off + 4]).unwrap_or("????");
        let len = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
            as usize;
        let data_start = off + 8;
        let data_end = data_start.saturating_add(len).min(bytes.len());
        let data = &bytes[data_start..data_end];

        match fourcc {
            "VP8X" if data.len() >= 10 => {
                out.has_alpha = (data[0] & 0x10) != 0;
                out.animated = (data[0] & 0x02) != 0;
                let w = 1 + (data[4] as u32 | ((data[5] as u32) << 8) | ((data[6] as u32) << 16));
                let h = 1 + (data[7] as u32 | ((data[8] as u32) << 8) | ((data[9] as u32) << 16));
                out.width = Some(w);
                out.height = Some(h);
            }
            "VP8 " if data.len() >= 10 && out.width.is_none() => {
                let w = (u16::from_le_bytes([data[6], data[7]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([data[8], data[9]]) & 0x3FFF) as u32;
                out.width = Some(w);
                out.height = Some(h);
            }
            "VP8L" if data.len() >= 5 && out.width.is_none() => {
                let bits = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
                out.width = Some((bits & 0x3FFF) + 1);
                out.height = Some(((bits >> 14) & 0x3FFF) + 1);
                out.has_alpha = ((bits >> 28) & 1) != 0;
            }
            "EXIF" => {
                out.exif_raw = Some(data.to_vec());
            }
            "XMP " => {
                out.xmp_xml = Some(
                    String::from_utf8_lossy(data)
                        .trim_matches('\0')
                        .to_string(),
                );
            }
            "ICCP" | "ANIM" | "ALPH" | "ANMF" => {}
            other => {
                out.extra_chunks.push(format!("{other} ({len} B)"));
            }
        }
        let padded = len + (len & 1);
        off = data_start.saturating_add(padded);
    }
    Some(out)
}

#[derive(Debug, Clone, Default)]
pub struct GifExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub version: String,
    pub xmp_xml: Option<String>,
    pub comments: Vec<String>,
}

pub fn parse_gif_bytes(bytes: &[u8]) -> Option<GifExtracted> {
    if bytes.len() < 14 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let mut out = GifExtracted {
        width: Some(u16::from_le_bytes([bytes[6], bytes[7]]) as u32),
        height: Some(u16::from_le_bytes([bytes[8], bytes[9]]) as u32),
        version: String::from_utf8_lossy(&bytes[..6]).to_string(),
        ..Default::default()
    };
    let packed = bytes[10];
    let mut off = 13usize;
    if (packed & 0x80) != 0 {
        let gct_size = 3 * (1usize << ((packed & 0x07) + 1));
        off = off.saturating_add(gct_size);
    }

    while off < bytes.len() {
        let kind = bytes[off];
        if kind == 0x3B {
            break;
        }
        if kind == 0x21 && off + 2 < bytes.len() {
            let label = bytes[off + 1];
            if label == 0xFF && off + 14 <= bytes.len() && bytes[off + 2] == 11 {
                let app_id = &bytes[off + 3..off + 14];
                if app_id == b"XMP DataXMP" {
                    // XMP packet runs raw until the 0x01, 0xFF, 0xFE ... magic trailer
                    let start = off + 14;
                    if let Some(pos) = bytes[start..].windows(3).position(|w| w == [0x01, 0xFF, 0xFE]) {
                        out.xmp_xml = Some(
                            String::from_utf8_lossy(&bytes[start..start + pos]).to_string(),
                        );
                        off = start + pos + 258;
                        continue;
                    }
                }
            }
            if label == 0xFE {
                let mut cur = off + 2;
                let mut comment = Vec::new();
                while cur < bytes.len() {
                    let sub_len = bytes[cur] as usize;
                    cur += 1;
                    if sub_len == 0 || cur + sub_len > bytes.len() {
                        break;
                    }
                    comment.extend_from_slice(&bytes[cur..cur + sub_len]);
                    cur += sub_len;
                }
                let txt = String::from_utf8_lossy(&comment).trim().to_string();
                if !txt.is_empty() {
                    out.comments.push(txt);
                }
                off = cur;
                continue;
            }
            // Skip other extension sub-blocks
            let mut cur = off + 2;
            while cur < bytes.len() {
                let sub_len = bytes[cur] as usize;
                cur += 1;
                if sub_len == 0 {
                    break;
                }
                cur = cur.saturating_add(sub_len);
            }
            off = cur;
        } else if kind == 0x2C && off + 10 < bytes.len() {
            let flags = bytes[off + 9];
            off += 10;
            if (flags & 0x80) != 0 {
                off += 3 * (1usize << ((flags & 0x07) + 1));
            }
            off += 1; // LZW min code size
            while off < bytes.len() {
                let sub_len = bytes[off] as usize;
                off += 1;
                if sub_len == 0 {
                    break;
                }
                off = off.saturating_add(sub_len);
            }
        } else {
            break;
        }
    }

    Some(out)
}

#[derive(Debug, Clone, Default)]
pub struct SvgExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub xmp_xml: Option<String>,
    pub title: Option<String>,
    pub desc: Option<String>,
    pub comments: Vec<String>,
}

pub fn parse_svg_bytes(bytes: &[u8]) -> Option<SvgExtracted> {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start_matches('\u{FEFF}').trim_start();
    if !(trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") || trimmed.contains("<svg")) {
        return None;
    }
    let mut out = SvgExtracted::default();

    let re_xmp = SVG_RE_XMP.get_or_init(|| Regex::new(r"(?is)<x:xmpmeta\b[\s\S]*?</x:xmpmeta>").unwrap());
    if let Some(m) = re_xmp.find(&text) {
        out.xmp_xml = Some(m.as_str().to_string());
    }
    let re_svg = SVG_RE_TAG.get_or_init(|| Regex::new(r"(?is)<svg\b[^>]*>").unwrap());
    if let Some(m) = re_svg.find(&text) {
        let tag = m.as_str();
        let rw = SVG_RE_W.get_or_init(|| Regex::new(r#"(?i)\swidth\s*=\s*["']\s*([\d.]+)"#).unwrap());
        if let Some(c) = rw.captures(tag) {
            out.width = c[1].parse::<f64>().ok().map(|v| v.round() as u32);
        }
        let rh = SVG_RE_H.get_or_init(|| Regex::new(r#"(?i)\sheight\s*=\s*["']\s*([\d.]+)"#).unwrap());
        if let Some(c) = rh.captures(tag) {
            out.height = c[1].parse::<f64>().ok().map(|v| v.round() as u32);
        }
        if out.width.is_none() || out.height.is_none() {
            let rvb = SVG_RE_VB.get_or_init(|| {
                Regex::new(r#"(?i)\sviewBox\s*=\s*["']\s*[-\d.]+[\s,]+[-\d.]+[\s,]+([\d.]+)[\s,]+([\d.]+)"#).unwrap()
            });
            if let Some(c) = rvb.captures(tag) {
                if out.width.is_none() {
                    out.width = c[1].parse::<f64>().ok().map(|v| v.round() as u32);
                }
                if out.height.is_none() {
                    out.height = c[2].parse::<f64>().ok().map(|v| v.round() as u32);
                }
            }
        }
    }
    let rt = SVG_RE_TITLE.get_or_init(|| Regex::new(r"(?is)<title\b[^>]*>([\s\S]*?)</title>").unwrap());
    if let Some(c) = rt.captures(&text) {
        let s = c[1].trim().to_string();
        if !s.is_empty() {
            out.title = Some(s);
        }
    }
    let rd = SVG_RE_DESC.get_or_init(|| Regex::new(r"(?is)<desc\b[^>]*>([\s\S]*?)</desc>").unwrap());
    if let Some(c) = rd.captures(&text) {
        let s = c[1].trim().to_string();
        if !s.is_empty() {
            out.desc = Some(s);
        }
    }
    Some(out)
}

#[derive(Debug, Clone, Default)]
pub struct PsdExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub channels: Option<u16>,
    pub bit_depth: Option<u16>,
    pub color_mode: Option<String>,
    pub xmp_xml: Option<String>,
    pub exif_raw: Option<Vec<u8>>,
    pub info: BTreeMap<String, String>,
}

/// Pure-Rust Photoshop PSD / PSB header + 8BIM Image Resource (XMP 0x0424 / EXIF 0x0422) parser.
pub fn parse_psd_bytes(bytes: &[u8]) -> Option<PsdExtracted> {
    if bytes.len() < 34 || &bytes[0..4] != b"8BPS" {
        return None;
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != 1 && version != 2 {
        return None;
    }
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    let height = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let width = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let bit_depth = u16::from_be_bytes([bytes[22], bytes[23]]);
    let mode_num = u16::from_be_bytes([bytes[24], bytes[25]]);
    let color_mode = match mode_num {
        0 => "Bitmap",
        1 => "Grayscale",
        2 => "Indexed",
        3 => "RGB",
        4 => "CMYK",
        7 => "Multichannel",
        8 => "Duotone",
        9 => "Lab",
        _ => "Other",
    }
    .to_string();

    let mut out = PsdExtracted {
        width: Some(width),
        height: Some(height),
        channels: Some(channels),
        bit_depth: Some(bit_depth),
        color_mode: Some(color_mode.clone()),
        ..Default::default()
    };
    out.info.insert(
        "Format".to_string(),
        if version == 2 {
            "PSB (Large Document)".to_string()
        } else {
            "PSD (Photoshop Document)".to_string()
        },
    );
    out.info.insert("Channels".to_string(), channels.to_string());
    out.info.insert("BitDepth".to_string(), format!("{bit_depth}-bit"));
    out.info.insert("ColorMode".to_string(), color_mode);

    // Skip Color Mode Data section
    let mut off = 26usize;
    if off + 4 > bytes.len() {
        return Some(out);
    }
    let color_len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        as usize;
    off = off.saturating_add(4).saturating_add(color_len);
    if off + 4 > bytes.len() {
        return Some(out);
    }
    let res_len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        as usize;
    off += 4;
    let res_end = off.saturating_add(res_len).min(bytes.len());

    while off + 12 <= res_end {
        if &bytes[off..off + 4] != b"8BIM" {
            break;
        }
        let res_id = u16::from_be_bytes([bytes[off + 4], bytes[off + 5]]);
        let name_len = bytes[off + 6] as usize;
        // Pascal string padded to even total length (1 + name_len)
        let name_padded = (name_len + 1 + 1) & !1;
        off += 6 + name_padded;
        if off + 4 > res_end {
            break;
        }
        let data_len =
            u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize;
        off += 4;
        if off + data_len > res_end {
            break;
        }
        let data = &bytes[off..off + data_len];
        match res_id {
            0x0424 => {
                // XMP metadata
                out.xmp_xml = Some(String::from_utf8_lossy(data).trim_matches('\0').to_string());
            }
            0x0422 => {
                // EXIF data 1
                out.exif_raw = Some(data.to_vec());
            }
            _ => {}
        }
        off += (data_len + 1) & !1;
    }

    Some(out)
}
