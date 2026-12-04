use crate::ffmpeg::{ffmpeg_path, ffprobe_json, hidden_command};
use crate::formats::ext_lower;
use crate::metadata::exif::{build_orientation_tiff, read_tiff_orientation};
use crate::metadata::mp4_mkv::{matroska_has_alpha, XMP_UUID};
use crate::metadata::png::PNG_SIG;
use crate::metadata::xmp::{build_xmp_packet, EditableMetadata};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static SVG_RE_META: OnceLock<Regex> = OnceLock::new();
static SVG_RE_COMMENT: OnceLock<Regex> = OnceLock::new();
static SVG_RE_OPEN: OnceLock<Regex> = OnceLock::new();

fn next_tmp_path(parent: &Path, stem: &str, ext: &str) -> PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    if ext.is_empty() {
        parent.join(format!(".{stem}.mxtmp-{pid}-{n}"))
    } else {
        parent.join(format!(".{stem}.mxtmp-{pid}-{n}.{ext}"))
    }
}

fn sniff_writable_image<'a>(bytes: &[u8], ext: &'a str) -> Option<&'a str> {
    if bytes.len() >= 8 && bytes[..8] == PNG_SIG {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("gif");
    }
    let head = &bytes[..bytes.len().min(256)];
    let txt = String::from_utf8_lossy(head);
    let trimmed = txt.trim_start_matches('\u{FEFF}').trim_start();
    if trimmed.starts_with("<svg") || (ext == "svg" && trimmed.starts_with("<?xml")) {
        return Some("svg");
    }
    match ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => Some(ext),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanMode {
    /// Strip ALL descriptive metadata (EXIF, XMP, IPTC, C2PA, text chunks, timestamps). Keeps color/HDR, orientation, timecode, alpha_mode.
    Bare,
    /// Whitelist sanitizer: strip provider metadata/C2PA/EXIF/text chunks, keeping only the file's XMP packet (Vividia / GIS Studio mode).
    KeepXmp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteResult {
    pub source_path: String,
    pub output_path: String,
    pub removed: Vec<String>,
    pub overwritten: bool,
    pub note: String,
}

// ── CRC32 for lossless PNG chunk writing ──

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for part in parts {
        for &b in *part {
            c ^= b as u32;
            for _ in 0..8 {
                if (c & 1) != 0 {
                    c = 0xEDB8_8320 ^ (c >> 1);
                } else {
                    c >>= 1;
                }
            }
        }
    }
    !c
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&[kind, data]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn png_xmp_chunk(xmp: &str) -> Vec<u8> {
    let mut data = Vec::with_capacity(22 + xmp.len());
    data.extend_from_slice(b"XML:com.adobe.xmp\0");
    data.extend_from_slice(&[0u8, 0, 0, 0]); // uncompressed, method 0, empty lang, empty translated keyword
    data.extend_from_slice(xmp.as_bytes());
    png_chunk(b"iTXt", &data)
}

/// Whitelist PNG chunks matching Vividia's `sanitize.mjs` (`PNG_KEEP`), plus APNG animation chunks.
fn is_png_keep_chunk(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"IHDR"
            | b"PLTE"
            | b"IDAT"
            | b"IEND"
            | b"tRNS"
            | b"gAMA"
            | b"cHRM"
            | b"sRGB"
            | b"iCCP"
            | b"sBIT"
            | b"cICP"
            | b"mDCv"
            | b"cLLi"
            | b"pHYs"
            | b"acTL"
            | b"fcTL"
            | b"fdAT"
    )
}

fn is_png_color_chunk(kind: &[u8]) -> bool {
    matches!(kind, b"sRGB" | b"iCCP" | b"cICP" | b"gAMA" | b"cHRM")
}

fn rewrite_png(bytes: &[u8], mode: Option<CleanMode>, new_xmp: Option<&str>) -> Result<(Vec<u8>, Vec<String>), String> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIG {
        return Err("Not a valid PNG file".to_string());
    }
    let mut removed = Vec::new();
    let mut orientation = 1u16;
    let mut kept_chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut off = 8usize;

    while off + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as usize;
        let kind: [u8; 4] = [bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]];
        let end = off + 12 + len;
        if end > bytes.len() {
            break;
        }
        let data = &bytes[off + 8..off + 8 + len];
        if &kind == b"eXIf" {
            orientation = read_tiff_orientation(data);
        }
        let is_xmp = matches!(&kind, b"iTXt" | b"tEXt" | b"zTXt")
            && data.starts_with(b"XML:com.adobe.xmp\0");

        let keep = match mode {
            Some(CleanMode::Bare) => is_png_keep_chunk(&kind),
            Some(CleanMode::KeepXmp) => is_png_keep_chunk(&kind) || (is_xmp && new_xmp.is_none()),
            None => !is_xmp, // Editing XMP replaces existing XMP chunk (iTXt/tEXt/zTXt)
        };

        if keep {
            kept_chunks.push((kind, bytes[off..end].to_vec()));
        } else {
            let ks = String::from_utf8_lossy(&kind);
            removed.push(format!("{ks} ({len} B)"));
        }
        off = end;
        if &kind == b"IEND" {
            if off < bytes.len() {
                removed.push(format!("trailing ({} B)", bytes.len() - off));
            }
            break;
        }
    }

    if kept_chunks.first().map(|c| &c.0) != Some(b"IHDR") {
        return Err("PNG missing IHDR chunk".to_string());
    }

    let mut out = Vec::with_capacity(bytes.len() + 2048);
    out.extend_from_slice(&PNG_SIG);

    // Insert orientation eXIf (if rotated) and new XMP right after IHDR + color chunks
    let mut insert_at = 1usize;
    while insert_at < kept_chunks.len() && is_png_color_chunk(&kept_chunks[insert_at].0) {
        insert_at += 1;
    }

    for (idx, (_, raw)) in kept_chunks.iter().enumerate() {
        if idx == insert_at {
            if matches!(mode, Some(CleanMode::Bare) | Some(CleanMode::KeepXmp)) && orientation != 1 {
                out.extend_from_slice(&png_chunk(b"eXIf", &build_orientation_tiff(orientation)));
            }
            if let Some(xmp) = new_xmp {
                out.extend_from_slice(&png_xmp_chunk(xmp));
            }
        }
        out.extend_from_slice(raw);
    }

    Ok((out, removed))
}

// ── JPEG lossless rewrite ──

const JPEG_XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const JPEG_XMP_EXT: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";

fn jpeg_segment(marker: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() + 2 > 0xFFFF {
        return Err("XMP payload exceeds 64 KB JPEG APP1 segment limit".to_string());
    }
    let mut out = Vec::with_capacity(4 + payload.len());
    out.push(0xFF);
    out.push(marker);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

fn rewrite_jpeg(bytes: &[u8], mode: Option<CleanMode>, new_xmp: Option<&str>) -> Result<(Vec<u8>, Vec<String>), String> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err("Not a valid JPEG file".to_string());
    }
    let mut removed = Vec::new();
    let mut orientation = 1u16;
    let mut kept: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut off = 2usize;

    while off + 2 <= bytes.len() {
        if bytes[off] != 0xFF {
            kept.push((0, bytes[off..].to_vec()));
            break;
        }
        let marker = bytes[off + 1];
        if marker == 0xFF {
            off += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            kept.push((marker, bytes[off..].to_vec()));
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            kept.push((marker, bytes[off..off + 2].to_vec()));
            off += 2;
            continue;
        }
        if off + 4 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]) as usize;
        let end = off + 2 + len;
        if len < 2 || end > bytes.len() {
            kept.push((marker, bytes[off..].to_vec()));
            break;
        }
        let data = &bytes[off + 4..end];
        let is_exif = marker == 0xE1 && data.starts_with(b"Exif\0\0");
        let is_xmp = marker == 0xE1
            && (data.starts_with(JPEG_XMP_PREFIX) || data.starts_with(JPEG_XMP_EXT));
        if is_exif {
            orientation = read_tiff_orientation(data);
        }

        let is_picture_app = matches!(marker, 0xE0 | 0xE2 | 0xEE); // JFIF, ICC, Adobe color
        let keep = match mode {
            Some(CleanMode::Bare) => {
                if marker == 0xFE || (0xE0..=0xEF).contains(&marker) {
                    is_picture_app
                } else {
                    true
                }
            }
            Some(CleanMode::KeepXmp) => {
                if is_xmp && new_xmp.is_none() {
                    true
                } else if marker == 0xFE || (0xE0..=0xEF).contains(&marker) {
                    is_picture_app
                } else {
                    true
                }
            }
            None => !is_xmp,
        };

        if keep {
            kept.push((marker, bytes[off..end].to_vec()));
        } else {
            let label = if marker == 0xFE {
                "COM".to_string()
            } else {
                format!("APP{}", marker & 0x0F)
            };
            removed.push(format!("{label} ({len} B)"));
        }
        off = end;
    }

    let mut out = Vec::with_capacity(bytes.len() + 2048);
    out.extend_from_slice(&[0xFF, 0xD8]);

    let mut insert_at = 0usize;
    while insert_at < kept.len() && kept[insert_at].0 == 0xE0 {
        insert_at += 1;
    }

    for (idx, (_, raw)) in kept.iter().enumerate() {
        if idx == insert_at {
            if matches!(mode, Some(CleanMode::Bare) | Some(CleanMode::KeepXmp)) && orientation != 1 {
                let mut exif_payload = b"Exif\0\0".to_vec();
                exif_payload.extend_from_slice(&build_orientation_tiff(orientation));
                out.extend_from_slice(&jpeg_segment(0xE1, &exif_payload)?);
            }
            if let Some(xmp) = new_xmp {
                let mut xmp_payload = JPEG_XMP_PREFIX.to_vec();
                xmp_payload.extend_from_slice(xmp.as_bytes());
                out.extend_from_slice(&jpeg_segment(0xE1, &xmp_payload)?);
            }
        }
        out.extend_from_slice(raw);
    }

    Ok((out, removed))
}

// ── WebP lossless RIFF rewrite (matches Vividia's webpWithMetadata & sanitizeWebp) ──

fn webp_chunk(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + data.len() + (data.len() & 1));
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if (data.len() & 1) == 1 {
        out.push(0);
    }
    out
}

fn rewrite_webp(bytes: &[u8], mode: Option<CleanMode>, new_xmp: Option<&str>) -> Result<(Vec<u8>, Vec<String>), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err("Not a valid WebP file".to_string());
    }
    let mut removed = Vec::new();
    let mut orientation = 1u16;
    let mut chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut off = 12usize;

    while off + 8 <= bytes.len() {
        let fourcc: [u8; 4] = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
        let len = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
            as usize;
        let data_end = (off + 8).saturating_add(len).min(bytes.len());
        let data = &bytes[off + 8..data_end];
        if &fourcc == b"EXIF" {
            orientation = read_tiff_orientation(data);
        }

        let is_core = matches!(
            &fourcc,
            b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP"
        );
        let keep = match mode {
            Some(CleanMode::Bare) => is_core,
            Some(CleanMode::KeepXmp) => is_core || (&fourcc == b"XMP " && new_xmp.is_none()),
            None => &fourcc != b"XMP ",
        };

        if keep {
            chunks.push((fourcc, data.to_vec()));
        } else {
            removed.push(format!("{} ({len} B)", String::from_utf8_lossy(&fourcc)));
        }
        off = off + 8 + len + (len & 1);
    }

    if matches!(mode, Some(CleanMode::Bare) | Some(CleanMode::KeepXmp)) && orientation != 1 {
        chunks.push((*b"EXIF", build_orientation_tiff(orientation)));
    }
    if let Some(xmp) = new_xmp {
        chunks.push((*b"XMP ", xmp.as_bytes().to_vec()));
    }

    let has_exif = chunks.iter().any(|(k, _)| k == b"EXIF");
    let has_xmp = chunks.iter().any(|(k, _)| k == b"XMP ");

    // Ensure VP8X header exists and flags match EXIF/XMP presence
    if (has_exif || has_xmp) && !chunks.iter().any(|(k, _)| k == b"VP8X") {
        let (w, h, alpha) = webp_dims_from_chunks(&chunks)?;
        let mut hdr = [0u8; 10];
        if alpha {
            hdr[0] |= 0x10;
        }
        let wm1 = (w.saturating_sub(1)).to_le_bytes();
        let hm1 = (h.saturating_sub(1)).to_le_bytes();
        hdr[4..7].copy_from_slice(&wm1[..3]);
        hdr[7..10].copy_from_slice(&hm1[..3]);
        chunks.insert(0, (*b"VP8X", hdr.to_vec()));
    }

    if let Some((_, vp8x)) = chunks.iter_mut().find(|(k, _)| k == b"VP8X") {
        if !vp8x.is_empty() {
            vp8x[0] = (vp8x[0] & !0x0C)
                | if has_exif { 0x08 } else { 0 }
                | if has_xmp { 0x04 } else { 0 };
        }
    }

    let mut body = Vec::new();
    for (k, d) in &chunks {
        body.extend_from_slice(&webp_chunk(k, d));
    }
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Ok((out, removed))
}

fn webp_dims_from_chunks(chunks: &[([u8; 4], Vec<u8>)]) -> Result<(u32, u32, bool), String> {
    for (k, d) in chunks {
        if k == b"VP8 " && d.len() >= 10 {
            let w = (u16::from_le_bytes([d[6], d[7]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([d[8], d[9]]) & 0x3FFF) as u32;
            return Ok((w, h, false));
        }
        if k == b"VP8L" && d.len() >= 5 {
            let bits = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            let alpha = ((bits >> 28) & 1) != 0;
            return Ok((w, h, alpha));
        }
    }
    Err("WebP missing VP8/VP8L bitstream chunk".to_string())
}

// ── GIF lossless rewrite ──

fn gif_sub_blocks_end(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() {
        let len = bytes[at] as usize;
        at += 1;
        if len == 0 {
            return at;
        }
        at = at.saturating_add(len);
    }
    bytes.len()
}

fn rewrite_gif(bytes: &[u8], mode: Option<CleanMode>, new_xmp: Option<&str>) -> Result<(Vec<u8>, Vec<String>), String> {
    if bytes.len() < 14 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return Err("Not a valid GIF file".to_string());
    }
    let packed = bytes[10];
    let head_end = 13 + if (packed & 0x80) != 0 {
        3 * (1usize << ((packed & 0x07) + 1))
    } else {
        0
    };
    if head_end > bytes.len() {
        return Err("Truncated GIF header".to_string());
    }
    let mut removed = Vec::new();
    let mut out = Vec::with_capacity(bytes.len() + 2048);
    out.extend_from_slice(&bytes[..head_end]);

    let mut at = head_end;
    while at < bytes.len() {
        let start = at;
        let kind = bytes[at];
        if kind == 0x3B {
            break;
        }
        if kind == 0x21 && at + 2 < bytes.len() {
            let label = bytes[at + 1];
            let is_xmp = label == 0xFF
                && at + 14 <= bytes.len()
                && bytes[at + 2] == 11
                && &bytes[at + 3..at + 14] == b"XMP DataXMP";
            let end = if is_xmp {
                let s = at + 14;
                bytes[s..]
                    .windows(3)
                    .position(|w| w == [0x01, 0xFF, 0xFE])
                    .map(|p| (s + p + 258).min(bytes.len()))
                    .unwrap_or(bytes.len())
            } else {
                gif_sub_blocks_end(bytes, at + 2)
            };
            let drop = match mode {
                Some(CleanMode::Bare) => is_xmp || label == 0xFE,
                Some(CleanMode::KeepXmp) => label == 0xFE || (is_xmp && new_xmp.is_some()),
                None => is_xmp,
            };
            if drop {
                removed.push(if is_xmp { "XMP".to_string() } else { "Comment".to_string() });
            } else {
                out.extend_from_slice(&bytes[start..end]);
            }
            at = end;
        } else if kind == 0x2C && at + 10 < bytes.len() {
            let flags = bytes[at + 9];
            let mut cur = at + 10;
            if (flags & 0x80) != 0 {
                cur += 3 * (1usize << ((flags & 0x07) + 1));
            }
            cur += 1;
            let end = gif_sub_blocks_end(bytes, cur);
            out.extend_from_slice(&bytes[start..end]);
            at = end;
        } else {
            out.extend_from_slice(&bytes[at..]);
            break;
        }
    }

    if let Some(xmp) = new_xmp {
        if &out[..6] == b"GIF87a" {
            out[..6].copy_from_slice(b"GIF89a");
        }
        out.extend_from_slice(&[0x21, 0xFF, 11]);
        out.extend_from_slice(b"XMP DataXMP");
        out.extend_from_slice(xmp.as_bytes());
        out.push(0x01);
        for b in (0u8..=255).rev() {
            out.push(b);
        }
        out.push(0x00);
    }
    out.push(0x3B);
    Ok((out, removed))
}

// ── SVG lossless rewrite ──

fn rewrite_svg(bytes: &[u8], mode: Option<CleanMode>, new_xmp: Option<&str>) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut text = String::from_utf8_lossy(bytes).to_string();
    let mut removed = Vec::new();
    let re_meta = SVG_RE_META
        .get_or_init(|| Regex::new(r"(?is)<metadata\b[^>]*?(?:/>|>[\s\S]*?</metadata\s*>)").unwrap());
    let re_comment = SVG_RE_COMMENT.get_or_init(|| Regex::new(r"(?s)<!--[\s\S]*?-->").unwrap());

    match mode {
        Some(CleanMode::Bare) => {
            if re_meta.is_match(&text) {
                removed.push("<metadata>".to_string());
                text = re_meta.replace_all(&text, "").to_string();
            }
            if re_comment.is_match(&text) {
                removed.push("XML comments".to_string());
                text = re_comment.replace_all(&text, "").to_string();
            }
        }
        Some(CleanMode::KeepXmp) => {
            if re_comment.is_match(&text) {
                removed.push("XML comments".to_string());
                text = re_comment.replace_all(&text, "").to_string();
            }
            if new_xmp.is_some() && re_meta.is_match(&text) {
                text = re_meta.replace_all(&text, "").to_string();
            }
        }
        None => {
            if re_meta.is_match(&text) {
                text = re_meta.replace_all(&text, "").to_string();
            }
        }
    }

    if let Some(xmp) = new_xmp {
        let re_svg = SVG_RE_OPEN.get_or_init(|| Regex::new(r"(?is)<svg\b[^>]*>").unwrap());
        let m = re_svg
            .find(&text)
            .ok_or_else(|| "SVG has no <svg> opening element".to_string())?;
        let at = m.end();
        text = format!("{}\n<metadata>\n{xmp}\n</metadata>{}", &text[..at], &text[at..]);
    }
    Ok((text.into_bytes(), removed))
}

// ── MP4 / MOV in-place XMP + sanitizer (matches Vividia's media-metadata-io.mjs & sanitize.mjs) ──

fn box_bytes(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(8 + body_len);
    out.extend_from_slice(&((body_len + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn zero_quicktime_times_in_moov(moov: &mut [u8]) {
    fn walk(slice: &mut [u8]) {
        let mut off = 0usize;
        while off + 8 <= slice.len() {
            let size = u32::from_be_bytes([slice[off], slice[off + 1], slice[off + 2], slice[off + 3]])
                as usize;
            let kind = [slice[off + 4], slice[off + 5], slice[off + 6], slice[off + 7]];
            if size < 8 || off + size > slice.len() {
                break;
            }
            let body = &mut slice[off + 8..off + size];
            if matches!(&kind, b"mvhd" | b"tkhd" | b"mdhd") {
                if body.len() >= 20 {
                    let version = body[0];
                    let zlen = if version == 1 { 16 } else { 8 };
                    for b in &mut body[4..4 + zlen] {
                        *b = 0;
                    }
                }
            } else if matches!(&kind, b"moov" | b"trak" | b"mdia") {
                walk(body);
            }
            off += size;
        }
    }
    if moov.len() > 8 {
        walk(&mut moov[8..]);
    }
}

fn embed_mp4_or_mov_xmp_inplace(
    file_path: &Path,
    xmp: Option<&str>,
    zero_times: bool,
    strip_all_meta: bool,
) -> Result<Vec<String>, String> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(file_path)
        .map_err(|e| format!("open mp4/mov: {e}"))?;
    let mut file_len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut removed = Vec::new();

    // Detect QuickTime MOV brand
    let mut head12 = [0u8; 12];
    f.read_exact(&mut head12).map_err(|e| e.to_string())?;
    let is_mov = &head12[4..8] == b"ftyp" && &head12[8..12] == b"qt  ";

    // Read top-level boxes
    let mut boxes: Vec<([u8; 4], u64, u64, u64)> = Vec::new();
    let mut at = 0u64;
    while at + 8 <= file_len {
        f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        let mut h = [0u8; 16];
        let n = f.read(&mut h).map_err(|e| e.to_string())?;
        if n < 8 {
            break;
        }
        let s32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let kind = [h[4], h[5], h[6], h[7]];
        let (hdr, sz) = if s32 == 1 && n >= 16 {
            (
                16u64,
                u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]),
            )
        } else if s32 == 0 {
            (8u64, file_len - at)
        } else {
            (8u64, s32)
        };
        if sz < hdr || at + sz > file_len {
            break;
        }
        boxes.push((kind, at, hdr, sz));
        at += sz;
    }

    // In Clean mode neutralize all top-level uuid / meta / udta boxes; in Edit mode only replace existing XMP uuid boxes
    for &(kind, start, hdr, sz) in boxes.iter().rev() {
        let should_neutralize = if strip_all_meta {
            &kind == b"uuid" || &kind == b"meta" || &kind == b"udta"
        } else if &kind == b"uuid" && sz >= hdr + 16 {
            let mut uuid = [0u8; 16];
            f.seek(SeekFrom::Start(start + hdr)).is_ok()
                && f.read_exact(&mut uuid).is_ok()
                && uuid == XMP_UUID
        } else {
            false
        };
        if should_neutralize {
            removed.push(format!("{} ({sz} B)", String::from_utf8_lossy(&kind)));
            if start + sz == file_len {
                f.set_len(start).map_err(|e| e.to_string())?;
                file_len = start;
            } else {
                // Convert in-place to `free` box + zero payload so chunk offsets never break
                f.seek(SeekFrom::Start(start + 4)).map_err(|e| e.to_string())?;
                f.write_all(b"free").map_err(|e| e.to_string())?;
                let payload_len = (sz - hdr) as usize;
                f.seek(SeekFrom::Start(start + hdr)).map_err(|e| e.to_string())?;
                let zeros = vec![0u8; payload_len.min(65536)];
                let mut left = payload_len;
                while left > 0 {
                    let chunk = left.min(zeros.len());
                    f.write_all(&zeros[..chunk]).map_err(|e| e.to_string())?;
                    left -= chunk;
                }
            }
        }
    }

    // Zero QuickTime times in moov if bare clean requested
    if zero_times || (is_mov && xmp.is_some()) {
        if let Some(&(_, moov_start, moov_hdr, moov_sz)) =
            boxes.iter().find(|b| &b.0 == b"moov")
        {
            if moov_hdr == 8 && moov_sz < 64 * 1024 * 1024 {
                f.seek(SeekFrom::Start(moov_start)).map_err(|e| e.to_string())?;
                let mut moov = vec![0u8; moov_sz as usize];
                f.read_exact(&mut moov).map_err(|e| e.to_string())?;
                if zero_times {
                    zero_quicktime_times_in_moov(&mut moov);
                }
                if is_mov && xmp.is_some() {
                    let rewritten = moov_with_xmp(&moov, xmp);
                    if moov_start + moov_sz == file_len {
                        f.seek(SeekFrom::Start(moov_start)).map_err(|e| e.to_string())?;
                        f.write_all(&rewritten).map_err(|e| e.to_string())?;
                        f.set_len(moov_start + rewritten.len() as u64)
                            .map_err(|e| e.to_string())?;
                    } else {
                        f.seek(SeekFrom::Start(moov_start + 4)).map_err(|e| e.to_string())?;
                        f.write_all(b"free").map_err(|e| e.to_string())?;
                        f.seek(SeekFrom::Start(file_len)).map_err(|e| e.to_string())?;
                        f.write_all(&rewritten).map_err(|e| e.to_string())?;
                    }
                    return Ok(removed);
                } else {
                    f.seek(SeekFrom::Start(moov_start)).map_err(|e| e.to_string())?;
                    f.write_all(&moov).map_err(|e| e.to_string())?;
                }
            }
        }
    }

    // For MP4 / M4V: append top-level Adobe XMP uuid box at EOF (zero chunk offset shift)
    if !is_mov {
        if let Some(xmp_str) = xmp {
            let uuid_box = box_bytes(b"uuid", &[&XMP_UUID, xmp_str.as_bytes()]);
            f.seek(SeekFrom::Start(file_len)).map_err(|e| e.to_string())?;
            f.write_all(&uuid_box).map_err(|e| e.to_string())?;
        }
    }

    Ok(removed)
}

fn moov_with_xmp(moov: &[u8], xmp: Option<&str>) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut udta_items: Vec<Vec<u8>> = Vec::new();
    let mut off = 8usize;
    while off + 8 <= moov.len() {
        let sz = u32::from_be_bytes([moov[off], moov[off + 1], moov[off + 2], moov[off + 3]])
            as usize;
        if sz < 8 || off + sz > moov.len() {
            break;
        }
        let kind = &moov[off + 4..off + 8];
        if kind == b"udta" {
            let mut u = off + 8;
            let uend = off + sz;
            while u + 8 <= uend {
                let usz = u32::from_be_bytes([moov[u], moov[u + 1], moov[u + 2], moov[u + 3]])
                    as usize;
                if usz < 8 || u + usz > uend {
                    break;
                }
                if &moov[u + 4..u + 8] != b"XMP_" {
                    udta_items.push(moov[u..u + usz].to_vec());
                }
                u += usz;
            }
        } else {
            parts.push(moov[off..off + sz].to_vec());
        }
        off += sz;
    }
    if let Some(x) = xmp {
        udta_items.push(box_bytes(b"XMP_", &[x.as_bytes()]));
    }
    if !udta_items.is_empty() {
        let refs: Vec<&[u8]> = udta_items.iter().map(|v| v.as_slice()).collect();
        parts.push(box_bytes(b"udta", &refs));
    }
    let refs: Vec<&[u8]> = parts.iter().map(|v| v.as_slice()).collect();
    box_bytes(b"moov", &refs)
}

fn make_output_path(source: &Path, suffix: &str, overwrite: bool) -> PathBuf {
    if overwrite {
        return source.to_path_buf();
    }
    let parent = source.parent().unwrap_or_else(|| Path::new("."));
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("media");
    let ext = source.extension().and_then(|s| s.to_str()).unwrap_or("");
    let mut cand = if ext.is_empty() {
        parent.join(format!("{stem}{suffix}"))
    } else {
        parent.join(format!("{stem}{suffix}.{ext}"))
    };
    let mut n = 2u32;
    while cand.exists() {
        cand = if ext.is_empty() {
            parent.join(format!("{stem}{suffix}_{n}"))
        } else {
            parent.join(format!("{stem}{suffix}_{n}.{ext}"))
        };
        n += 1;
    }
    cand
}

fn commit_temp_file(tmp: &Path, target: &Path) -> Result<(), String> {
    if target.exists() {
        // On Windows std::fs::rename can fail if target exists or is briefly locked; retry safely without deleting target first
        for attempt in 0..8 {
            if std::fs::rename(tmp, target).is_ok() {
                return Ok(());
            }
            if std::fs::copy(tmp, target).is_ok() {
                let _ = std::fs::remove_file(tmp);
                return Ok(());
            }
            if attempt < 7 {
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
        }
        let _ = std::fs::remove_file(tmp);
        return Err("Failed to replace target file (file may be open in another app)".to_string());
    }
    std::fs::rename(tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        format!("Failed to commit output file: {e}")
    })
}

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("out");
    let tmp = next_tmp_path(parent, name, "");
    std::fs::write(&tmp, bytes).map_err(|e| format!("Failed to write temp file: {e}"))?;
    commit_temp_file(&tmp, target)
}

fn extract_source_timecode(source: &Path) -> Option<String> {
    let val = ffprobe_json(source).ok()?;
    if let Some(tc) = val
        .get("format")
        .and_then(|f| f.get("tags"))
        .and_then(|t| t.as_object())
        .and_then(|m| {
            m.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("timecode"))
                .and_then(|(_, v)| v.as_str())
        })
    {
        if !tc.trim().is_empty() {
            return Some(tc.trim().to_string());
        }
    }
    if let Some(streams) = val.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            if let Some(tc) = s
                .get("tags")
                .and_then(|t| t.as_object())
                .and_then(|m| {
                    m.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("timecode"))
                        .and_then(|(_, v)| v.as_str())
                })
            {
                if !tc.trim().is_empty() {
                    return Some(tc.trim().to_string());
                }
            }
        }
    }
    None
}

fn run_ffmpeg_remux(source: &Path, target: &Path, ext: &str, mode: CleanMode, xmp: Option<&str>) -> Result<Vec<String>, String> {
    let bin = ffmpeg_path().ok_or_else(|| "FFmpeg not found in PATH".to_string())?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = next_tmp_path(parent, "remux", ext);

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        source.to_string_lossy().into(),
    ];

    match ext {
        "mp4" | "m4v" | "mov" => {
            let is_mov = ext == "mov";
            let source_tc = extract_source_timecode(source);
            args.extend([
                "-map".into(),
                "0:v?".into(),
                "-map".into(),
                "0:a?".into(),
                "-c".into(),
                "copy".into(),
                "-map_metadata".into(),
                "-1".into(),
                "-map_chapters".into(),
                "-1".into(),
                "-fflags".into(),
                "+bitexact".into(),
                "-movflags".into(),
                if is_mov {
                    "+write_colr".into()
                } else {
                    "+faststart".into()
                },
            ]);
            if let Some(tc) = source_tc {
                args.extend(["-metadata".into(), format!("timecode={tc}")]);
            }
        }
        "webm" | "mkv" => {
            let has_alpha = matroska_has_alpha(source);
            args.extend([
                "-map".into(),
                "0".into(),
                "-c".into(),
                "copy".into(),
                "-map_metadata".into(),
                "-1".into(),
                "-map_chapters".into(),
                "-1".into(),
                "-fflags".into(),
                "+bitexact".into(),
            ]);
            // Preserve WebM/MKV transparency flag! (Vividia v1567 fix)
            if has_alpha {
                args.extend(["-metadata:s:v:0".into(), "alpha_mode=1".into()]);
            }
        }
        "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "opus" => {
            args.extend([
                "-map".into(),
                "0:a".into(),
                "-c".into(),
                "copy".into(),
                "-map_metadata".into(),
                "-1".into(),
                "-map_chapters".into(),
                "-1".into(),
                "-fflags".into(),
                "+bitexact".into(),
            ]);
            if ext == "mp3" {
                args.extend([
                    "-id3v2_version".into(),
                    "0".into(),
                    "-write_id3v1".into(),
                    "0".into(),
                ]);
            }
        }
        _ => {
            args.extend([
                "-map".into(),
                "0".into(),
                "-c".into(),
                "copy".into(),
                "-map_metadata".into(),
                "-1".into(),
                "-fflags".into(),
                "+bitexact".into(),
            ]);
        }
    }
    args.push(tmp.to_string_lossy().into());

    let out = hidden_command(bin)
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to spawn ffmpeg: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "FFmpeg remux failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let mut removed = vec!["container metadata & chapters".to_string()];
    if matches!(ext, "mp4" | "m4v" | "mov") {
        let extra = embed_mp4_or_mov_xmp_inplace(&tmp, xmp, mode == CleanMode::Bare, true)?;
        removed.extend(extra);
    }

    commit_temp_file(&tmp, target)?;
    Ok(removed)
}

/// Losslessly clean/strip metadata from a media file (Bare or KeepXmp mode).
pub fn clean_media_file(
    source_str: &str,
    mode: CleanMode,
    overwrite: bool,
    existing_xmp: Option<&str>,
) -> Result<WriteResult, String> {
    let source = PathBuf::from(source_str);
    if !source.is_file() {
        return Err(format!("File not found: {source_str}"));
    }
    let ext = ext_lower(&source);
    let suffix = if mode == CleanMode::KeepXmp {
        "_sanitized"
    } else {
        "_clean"
    };
    let target = make_output_path(&source, suffix, overwrite);

    let (removed, note) = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => {
            let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
            let real_fmt = sniff_writable_image(&bytes, &ext).unwrap_or(ext.as_str());
            match real_fmt {
                "png" => {
                    let (out, rem) = rewrite_png(&bytes, Some(mode), None)?;
                    atomic_write(&target, &out)?;
                    (rem, "Lossless PNG chunk rewrite (pixels, APNG, orientation & color/HDR untouched)".to_string())
                }
                "jpg" | "jpeg" => {
                    let (out, rem) = rewrite_jpeg(&bytes, Some(mode), None)?;
                    atomic_write(&target, &out)?;
                    (rem, "Lossless JPEG segment rewrite (pixels, ICC & orientation preserved)".to_string())
                }
                "webp" => {
                    let (out, rem) = rewrite_webp(&bytes, Some(mode), None)?;
                    atomic_write(&target, &out)?;
                    (rem, "Lossless WebP RIFF rewrite (pixels & orientation preserved)".to_string())
                }
                "gif" => {
                    let (out, rem) = rewrite_gif(&bytes, Some(mode), None)?;
                    atomic_write(&target, &out)?;
                    (rem, "Lossless GIF block rewrite (all animation frames preserved)".to_string())
                }
                "svg" => {
                    let (out, rem) = rewrite_svg(&bytes, Some(mode), None)?;
                    atomic_write(&target, &out)?;
                    (rem, "SVG metadata/comments cleaned".to_string())
                }
                _ => {
                    return Err(format!(
                        "Lossless metadata cleaning is not yet supported for .{ext} files."
                    ));
                }
            }
        }
        "mp4" | "m4v" | "mov" => {
            let keep = if mode == CleanMode::KeepXmp {
                existing_xmp
            } else {
                None
            };
            let rem = run_ffmpeg_remux(&source, &target, &ext, mode, keep)?;
            (rem, "Lossless stream-copy remux (zero re-encoding, C2PA/provider boxes stripped, timecode preserved)".to_string())
        }
        "webm" | "mkv" | "avi" | "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "opus" => {
            let rem = run_ffmpeg_remux(&source, &target, &ext, mode, None)?;
            (rem, "Lossless FFmpeg stream-copy strip (alpha_mode preserved on WebM/MKV)".to_string())
        }
        _ => {
            return Err(format!(
                "Lossless metadata cleaning is not yet supported for .{ext} files."
            ));
        }
    };

    Ok(WriteResult {
        source_path: source_str.to_string(),
        output_path: target.to_string_lossy().to_string(),
        removed,
        overwritten: overwrite,
        note,
    })
}

/// Losslessly write/update XMP + IPTC 2025.1 metadata on a media file.
pub fn edit_media_file(
    source_str: &str,
    meta: &EditableMetadata,
    overwrite: bool,
) -> Result<WriteResult, String> {
    let source = PathBuf::from(source_str);
    if !source.is_file() {
        return Err(format!("File not found: {source_str}"));
    }
    let ext = ext_lower(&source);
    let target = make_output_path(&source, "_edited", overwrite);
    let xmp = build_xmp_packet(meta);

    let (removed, note) = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => {
            let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
            let real_fmt = sniff_writable_image(&bytes, &ext).unwrap_or(ext.as_str());
            match real_fmt {
                "png" => {
                    let (out, rem) = rewrite_png(&bytes, None, Some(&xmp))?;
                    atomic_write(&target, &out)?;
                    (rem, "Losslessly updated XMP iTXt packet in PNG".to_string())
                }
                "jpg" | "jpeg" => {
                    let (out, rem) = rewrite_jpeg(&bytes, None, Some(&xmp))?;
                    atomic_write(&target, &out)?;
                    (rem, "Losslessly updated XMP APP1 segment in JPEG".to_string())
                }
                "webp" => {
                    let (out, rem) = rewrite_webp(&bytes, None, Some(&xmp))?;
                    atomic_write(&target, &out)?;
                    (rem, "Losslessly updated XMP chunk in WebP".to_string())
                }
                "gif" => {
                    let (out, rem) = rewrite_gif(&bytes, None, Some(&xmp))?;
                    atomic_write(&target, &out)?;
                    (rem, "Losslessly updated XMP application extension in GIF".to_string())
                }
                "svg" => {
                    let (out, rem) = rewrite_svg(&bytes, None, Some(&xmp))?;
                    atomic_write(&target, &out)?;
                    (rem, "Updated <metadata> XMP block in SVG".to_string())
                }
                _ => {
                    return Err(format!(
                        "Lossless metadata editing is not supported for .{ext} files."
                    ));
                }
            }
        }
        "mp4" | "m4v" | "mov" => {
            // Always edit on a temp copy first so an error/crash never corrupts the original file
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            let tmp = next_tmp_path(parent, "edit", &ext);
            std::fs::copy(&source, &tmp)
                .map_err(|e| format!("Failed to copy video for editing: {e}"))?;
            let rem = match embed_mp4_or_mov_xmp_inplace(&tmp, Some(&xmp), false, false) {
                Ok(r) => r,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            };
            commit_temp_file(&tmp, &target)?;
            (rem, "Losslessly embedded XMP packet in MP4/MOV without re-encoding".to_string())
        }
        "webm" | "mkv" | "mp3" | "wav" | "m4a" | "flac" | "ogg" | "opus" => {
            // Write standard container comment/description tags via FFmpeg stream-copy
            let bin = ffmpeg_path().ok_or_else(|| "FFmpeg not found in PATH".to_string())?;
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            let tmp = next_tmp_path(parent, "edit", &ext);
            let has_alpha = matches!(ext.as_str(), "webm" | "mkv") && matroska_has_alpha(&source);
            let mut args = vec![
                "-y".into(),
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-i".into(),
                source.to_string_lossy().into(),
                "-map".into(),
                "0".into(),
                "-c".into(),
                "copy".into(),
            ];
            if has_alpha {
                args.extend(["-metadata:s:v:0".into(), "alpha_mode=1".into()]);
            }
            if let Some(ref p) = meta.prompt {
                if !p.trim().is_empty() {
                    args.extend(["-metadata".into(), format!("comment={}", p.trim())]);
                }
            }
            if let Some(ref d) = meta.description {
                if !d.trim().is_empty() {
                    args.extend(["-metadata".into(), format!("description={}", d.trim())]);
                }
            }
            if let Some(ref a) = meta.author {
                if !a.trim().is_empty() {
                    args.extend(["-metadata".into(), format!("artist={}", a.trim())]);
                }
            }
            if let Some(ref t) = meta.creator_tool {
                if !t.trim().is_empty() {
                    args.extend(["-metadata".into(), format!("encoder={}", t.trim())]);
                }
            }
            args.push(tmp.to_string_lossy().into());
            let out = hidden_command(bin)
                .args(&args)
                .output()
                .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
            if !out.status.success() {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!(
                    "FFmpeg tag update failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            commit_temp_file(&tmp, &target)?;
            (Vec::new(), "Losslessly updated container tags via FFmpeg stream-copy".to_string())
        }
        _ => {
            return Err(format!(
                "Lossless metadata editing is not supported for .{ext} files."
            ));
        }
    };

    Ok(WriteResult {
        source_path: source_str.to_string(),
        output_path: target.to_string_lossy().to_string(),
        removed,
        overwritten: overwrite,
        note,
    })
}
