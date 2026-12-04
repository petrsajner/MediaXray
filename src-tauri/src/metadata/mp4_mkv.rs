use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Adobe's UUID for an XMP box in an ISO base media file (XMP Part 3, matches Vividia's XMP_UUID).
pub const XMP_UUID: [u8; 16] = [
    0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF,
    0xAC,
];

/// C2PA / JUMBF UUID in ISO BMFF (`d8fec3d6-1b0e-483c-9297-5828877ec481`).
pub const JUMBF_UUID: [u8; 16] = [
    0xD8, 0xFE, 0xC3, 0xD6, 0x1B, 0x0E, 0x48, 0x3C, 0x92, 0x97, 0x58, 0x28, 0x87, 0x7E, 0xC4,
    0x81,
];

#[derive(Debug, Clone, Default)]
pub struct Mp4Extracted {
    pub major_brand: Option<String>,
    pub is_mov: bool,
    pub xmp_xml: Option<String>,
    pub c2pa_raw: Vec<u8>,
    pub private_uuid_boxes: Vec<String>,
    pub has_udta_or_meta: bool,
    pub box_summary: Vec<String>,
}

fn read_box_header(file: &mut File, at: u64, file_len: u64) -> Option<([u8; 4], u64, u64)> {
    if at + 8 > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut head = [0u8; 16];
    let n = file.read(&mut head).ok()?;
    if n < 8 {
        return None;
    }
    let size32 = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
    let kind = [head[4], head[5], head[6], head[7]];
    let (header, size) = if size32 == 1 {
        if n < 16 {
            return None;
        }
        let s64 = u64::from_be_bytes([
            head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
        ]);
        (16u64, s64)
    } else if size32 == 0 {
        (8u64, file_len - at)
    } else {
        (8u64, size32)
    };
    if size < header || at.saturating_add(size) > file_len {
        return None;
    }
    Some((kind, header, size))
}

fn read_slice(file: &mut File, at: u64, len: usize, max_bytes: usize) -> Option<Vec<u8>> {
    let capped = len.min(max_bytes);
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut buf = vec![0u8; capped];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn parse_moov_children(bytes: &[u8], out: &mut Mp4Extracted) {
    let mut at = 0usize;
    while at + 8 <= bytes.len() {
        let mut size = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
            as usize;
        let kind = &bytes[at + 4..at + 8];
        let mut header = 8usize;
        if size == 1 && at + 16 <= bytes.len() {
            size = u64::from_be_bytes([
                bytes[at + 8],
                bytes[at + 9],
                bytes[at + 10],
                bytes[at + 11],
                bytes[at + 12],
                bytes[at + 13],
                bytes[at + 14],
                bytes[at + 15],
            ]) as usize;
            header = 16;
        } else if size == 0 {
            size = bytes.len() - at;
        }
        if size < header || at + size > bytes.len() {
            break;
        }
        let body = &bytes[at + header..at + size];
        if kind == b"udta" {
            out.has_udta_or_meta = true;
            // Walk children of udta looking for XMP_ (QuickTime MOV XMP)
            let mut u = 0usize;
            while u + 8 <= body.len() {
                let usize32 =
                    u32::from_be_bytes([body[u], body[u + 1], body[u + 2], body[u + 3]]) as usize;
                let ukind = &body[u + 4..u + 8];
                if usize32 < 8 || u + usize32 > body.len() {
                    break;
                }
                if ukind == b"XMP_" {
                    out.xmp_xml = Some(
                        String::from_utf8_lossy(&body[u + 8..u + usize32])
                            .trim_matches('\0')
                            .to_string(),
                    );
                }
                u += usize32;
            }
        } else if kind == b"meta" {
            out.has_udta_or_meta = true;
        } else if kind == b"uuid" && body.len() >= 16 {
            let uuid = &body[..16];
            if uuid == XMP_UUID {
                out.xmp_xml = Some(
                    String::from_utf8_lossy(&body[16..])
                        .trim_matches('\0')
                        .to_string(),
                );
            } else {
                let hex = format_uuid(uuid);
                out.private_uuid_boxes
                    .push(format!("{hex} ({} B)", body.len()));
                out.c2pa_raw.extend_from_slice(&body[16..]);
            }
        }
        at += size;
    }
}

pub fn format_uuid(u: &[u8]) -> String {
    if u.len() < 16 {
        return String::new();
    }
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15]
    )
}

/// Inspect MP4 / MOV / M4V boxes on disk without reading `mdat` video frames.
pub fn parse_mp4_file(path: &Path) -> Option<Mp4Extracted> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 12 {
        return None;
    }

    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    let first_kind = &head[4..8];
    if !matches!(
        first_kind,
        b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide" | b"skip"
    ) {
        return None;
    }

    let mut out = Mp4Extracted::default();
    let mut at = 0u64;
    while let Some((kind, header, size)) = read_box_header(&mut file, at, file_len) {
        let kind_str = String::from_utf8_lossy(&kind).to_string();
        let body_at = at + header;
        let body_len = (size - header) as usize;
        out.box_summary.push(format!("{kind_str} ({size} B)"));

        match &kind {
            b"ftyp" if body_len >= 4 => {
                if let Some(b) = read_slice(&mut file, body_at, body_len.min(64), 64) {
                    let brand = String::from_utf8_lossy(&b[..4]).to_string();
                    out.is_mov = brand == "qt  ";
                    out.major_brand = Some(brand.trim().to_string());
                }
            }
            b"uuid" if body_len >= 16 => {
                if let Some(b) = read_slice(&mut file, body_at, body_len, 4 * 1024 * 1024) {
                    let uuid = &b[..16];
                    if uuid == XMP_UUID {
                        out.xmp_xml = Some(
                            String::from_utf8_lossy(&b[16..])
                                .trim_matches('\0')
                                .to_string(),
                        );
                    } else {
                        let hex = format_uuid(uuid);
                        let label = if uuid == JUMBF_UUID {
                            format!("JUMBF/C2PA {hex} ({body_len} B)")
                        } else {
                            format!("UUID {hex} ({body_len} B)")
                        };
                        out.private_uuid_boxes.push(label);
                        out.c2pa_raw.extend_from_slice(&b[16..]);
                    }
                }
            }
            b"moov" => {
                // Only inspect moov if reasonably sized (< 32 MB) without silently truncating at 4 MB
                if body_len <= 32 * 1024 * 1024 {
                    if let Some(b) = read_slice(&mut file, body_at, body_len, 32 * 1024 * 1024) {
                        parse_moov_children(&b, &mut out);
                    }
                }
            }
            b"meta" | b"udta" => {
                out.has_udta_or_meta = true;
                if body_len <= 4 * 1024 * 1024 {
                    if let Some(b) = read_slice(&mut file, body_at, body_len, 4 * 1024 * 1024) {
                        if b.windows(4).any(|w| w == b"c2pa" || w == b"jumb") {
                            out.c2pa_raw.extend_from_slice(&b);
                        }
                    }
                }
            }
            _ => {}
        }

        at = at.saturating_add(size);
    }

    Some(out)
}

// ── Matroska / WebM EBML AlphaMode=1 detection (matches Vividia's matroskaHasAlpha) ──

fn ebml_vint(bytes: &[u8], at: usize, is_id: bool) -> Option<(u64, usize, bool)> {
    let first = *bytes.get(at)?;
    if first == 0 {
        return None;
    }
    let mut len = 1usize;
    while len <= 8 && (first & (0x80 >> (len - 1))) == 0 {
        len += 1;
    }
    if len > 8 || at + len > bytes.len() {
        return None;
    }
    let mask = if len >= 8 { 0u8 } else { 0xFFu8 >> len };
    let mut val = if is_id {
        first as u64
    } else {
        (first & mask) as u64
    };
    let mut unknown = !is_id && val == mask as u64;
    for i in 1..len {
        let b = bytes[at + i];
        val = (val << 8) | (b as u64);
        if b != 0xFF {
            unknown = false;
        }
    }
    Some((val, len, unknown))
}

fn walk_ebml(bytes: &[u8], mut at: usize, end: usize) -> Vec<(u64, usize, usize)> {
    let mut out = Vec::new();
    while at < end {
        let Some((id, id_len, _)) = ebml_vint(bytes, at, true) else {
            break;
        };
        if id_len > 4 {
            break;
        }
        let Some((sz, sz_len, unknown)) = ebml_vint(bytes, at + id_len, false) else {
            break;
        };
        let body = at + id_len + sz_len;
        let body_end = if unknown {
            end
        } else {
            end.min(body.saturating_add(sz as usize))
        };
        out.push((id, body, body_end));
        if unknown {
            break;
        }
        at = body_end;
    }
    out
}

/// Checks whether a WebM/MKV file has a video track with `AlphaMode = 1` (transparency).
pub fn matroska_has_alpha(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = vec![0u8; 256 * 1024];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    buf.truncate(n);
    if buf.len() < 4 || buf[..4] != [0x1A, 0x45, 0xDF, 0xA3] {
        return false;
    }
    for (top_id, ts, te) in walk_ebml(&buf, 0, buf.len()) {
        if top_id != 0x1853_8067 {
            continue;
        }
        for (part_id, ps, pe) in walk_ebml(&buf, ts, te) {
            if part_id == 0x1F43_B675 {
                return false; // Cluster reached
            }
            if part_id != 0x1654_AE6B {
                continue; // Tracks
            }
            for (tr_id, trs, tre) in walk_ebml(&buf, ps, pe) {
                if tr_id != 0xAE {
                    continue;
                }
                for (f_id, fs, fe) in walk_ebml(&buf, trs, tre) {
                    if f_id != 0xE0 {
                        continue; // Video
                    }
                    for (item_id, is, ie) in walk_ebml(&buf, fs, fe) {
                        if item_id == 0x53C0 {
                            let mut mode = 0u64;
                            for &b in &buf[is..ie] {
                                mode = (mode << 8) | (b as u64);
                            }
                            if mode == 1 {
                                return true;
                            }
                        }
                    }
                }
            }
            return false;
        }
    }
    false
}
