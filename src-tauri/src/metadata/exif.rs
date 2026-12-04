use std::collections::BTreeMap;

fn read_u16(data: &[u8], off: usize, le: bool) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(if le {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

fn read_u32(data: &[u8], off: usize, le: bool) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

fn read_i32(data: &[u8], off: usize, le: bool) -> Option<i32> {
    let b = data.get(off..off + 4)?;
    Some(if le {
        i32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        i32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

fn tag_name(tag: u16, is_exif_sub: bool) -> Option<&'static str> {
    if is_exif_sub {
        return match tag {
            0x829A => Some("ExposureTime"),
            0x829D => Some("FNumber"),
            0x8822 => Some("ExposureProgram"),
            0x8827 => Some("ISO"),
            0x9000 => Some("ExifVersion"),
            0x9003 => Some("DateTimeOriginal"),
            0x9004 => Some("DateTimeDigitized"),
            0x9010 => Some("OffsetTime"),
            0x9011 => Some("OffsetTimeOriginal"),
            0x9204 => Some("ExposureBias"),
            0x9209 => Some("Flash"),
            0x920A => Some("FocalLength"),
            0x9286 => Some("UserComment"),
            0xA001 => Some("ColorSpace"),
            0xA002 => Some("PixelXDimension"),
            0xA003 => Some("PixelYDimension"),
            0xA405 => Some("FocalLengthIn35mm"),
            0xA431 => Some("BodySerialNumber"),
            0xA433 => Some("LensMake"),
            0xA434 => Some("LensModel"),
            _ => None,
        };
    }
    match tag {
        0x0100 => Some("ImageWidth"),
        0x0101 => Some("ImageLength"),
        0x0102 => Some("BitsPerSample"),
        0x010E => Some("ImageDescription"),
        0x010F => Some("Make"),
        0x0110 => Some("Model"),
        0x0112 => Some("Orientation"),
        0x011A => Some("XResolution"),
        0x011B => Some("YResolution"),
        0x0128 => Some("ResolutionUnit"),
        0x0131 => Some("Software"),
        0x0132 => Some("DateTime"),
        0x013B => Some("Artist"),
        0x013E => Some("WhitePoint"),
        0x8298 => Some("Copyright"),
        0x9C9B => Some("XPTitle"),
        0x9C9C => Some("XPComment"),
        0x9C9D => Some("XPAuthor"),
        0x9C9E => Some("XPKeywords"),
        0x9C9F => Some("XPSubject"),
        _ => None,
    }
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let mut u16s = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let v = u16::from_le_bytes([chunk[0], chunk[1]]);
        if v == 0 {
            break;
        }
        u16s.push(v);
    }
    String::from_utf16_lossy(&u16s).trim().to_string()
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let mut u16s = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let v = u16::from_be_bytes([chunk[0], chunk[1]]);
        if v == 0 {
            break;
        }
        u16s.push(v);
    }
    String::from_utf16_lossy(&u16s).trim().to_string()
}

fn decode_user_comment(raw: &[u8], le: bool) -> String {
    if raw.len() >= 8 {
        let prefix = &raw[..8];
        let body = &raw[8..];
        if prefix.starts_with(b"UNICODE\0") {
            // Try UTF-16BE first (A1111/Pillow commonly writes UTF-16BE even in LE TIFF), fall back to LE
            let be_nulls = body.iter().step_by(2).filter(|&&b| b == 0).count();
            let le_nulls = body.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
            if be_nulls > le_nulls {
                return decode_utf16_be(body);
            } else if le_nulls > be_nulls {
                return decode_utf16_le(body);
            }
            let s = if le {
                decode_utf16_le(body)
            } else {
                decode_utf16_be(body)
            };
            if !s.is_empty() {
                return s;
            }
        } else if prefix.starts_with(b"ASCII\0\0\0") {
            return String::from_utf8_lossy(body)
                .trim_matches('\0')
                .trim()
                .to_string();
        }
    }
    String::from_utf8_lossy(raw)
        .trim_matches('\0')
        .trim()
        .to_string()
}

fn decode_entry_value(
    tiff: &[u8],
    tag: u16,
    typ: u16,
    count: u32,
    val_off_bytes: &[u8],
    le: bool,
) -> Option<String> {
    let type_size: usize = match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    };
    let total_bytes = (count as usize).checked_mul(type_size)?;
    if total_bytes == 0 || total_bytes > 2 * 1024 * 1024 {
        return None;
    }

    let raw: &[u8] = if total_bytes <= 4 {
        &val_off_bytes[..total_bytes]
    } else {
        let off = read_u32(val_off_bytes, 0, le)? as usize;
        tiff.get(off..off + total_bytes)?
    };

    if tag == 0x9286 {
        return Some(decode_user_comment(raw, le));
    }
    if matches!(tag, 0x9C9B..=0x9C9F) {
        return Some(decode_utf16_le(raw));
    }

    match typ {
        1 => {
            if count == 1 {
                Some(raw[0].to_string())
            } else {
                let vals: Vec<String> = raw.iter().take(8).map(|b| b.to_string()).collect();
                Some(vals.join(", "))
            }
        }
        2 => {
            let s = String::from_utf8_lossy(raw)
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if s.is_empty() { None } else { Some(s) }
        }
        3 => {
            if count == 1 {
                let v = read_u16(raw, 0, le)?;
                if tag == 0x0112 {
                    let desc = match v {
                        1 => "Normal",
                        2 => "Mirror horizontal",
                        3 => "Rotate 180°",
                        4 => "Mirror vertical",
                        5 => "Mirror horizontal + Rotate 270°",
                        6 => "Rotate 90° CW",
                        7 => "Mirror horizontal + Rotate 90°",
                        8 => "Rotate 270° CW",
                        _ => "",
                    };
                    if desc.is_empty() {
                        Some(v.to_string())
                    } else {
                        Some(format!("{v} ({desc})"))
                    }
                } else if tag == 0xA001 {
                    match v {
                        1 => Some("1 (sRGB)".to_string()),
                        65535 => Some("Uncalibrated".to_string()),
                        _ => Some(v.to_string()),
                    }
                } else {
                    Some(v.to_string())
                }
            } else {
                let vals: Vec<String> = (0..count.min(8) as usize)
                    .filter_map(|i| read_u16(raw, i * 2, le).map(|v| v.to_string()))
                    .collect();
                Some(vals.join(", "))
            }
        }
        4 => {
            if count == 1 {
                Some(read_u32(raw, 0, le)?.to_string())
            } else {
                let vals: Vec<String> = (0..count.min(8) as usize)
                    .filter_map(|i| read_u32(raw, i * 4, le).map(|v| v.to_string()))
                    .collect();
                Some(vals.join(", "))
            }
        }
        5 => {
            let num = read_u32(raw, 0, le)?;
            let den = read_u32(raw, 4, le)?;
            if den == 0 {
                None
            } else if den == 1 {
                Some(num.to_string())
            } else if num < den && tag == 0x829A {
                Some(format!("{num}/{den} s"))
            } else {
                Some(format!("{:.2}", num as f64 / den as f64))
            }
        }
        10 => {
            let num = read_i32(raw, 0, le)?;
            let den = read_i32(raw, 4, le)?;
            if den == 0 {
                None
            } else {
                Some(format!("{:.2}", num as f64 / den as f64))
            }
        }
        7 => {
            // Undefined (e.g. ExifVersion)
            if raw.len() <= 64 && raw.iter().all(|&b| b.is_ascii_graphic() || b == b' ') {
                Some(String::from_utf8_lossy(raw).to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn read_rational_f64(tiff: &[u8], off: usize, le: bool) -> Option<f64> {
    let num = read_u32(tiff, off, le)? as f64;
    let den = read_u32(tiff, off + 4, le)? as f64;
    if den == 0.0 { None } else { Some(num / den) }
}

fn parse_gps_ifd(tiff: &[u8], ifd_off: usize, le: bool, out: &mut BTreeMap<String, String>) {
    let Some(count) = read_u16(tiff, ifd_off, le) else {
        return;
    };
    let mut lat_ref = String::new();
    let mut lon_ref = String::new();
    let mut lat_dms: Option<(f64, f64, f64)> = None;
    let mut lon_dms: Option<(f64, f64, f64)> = None;
    let mut alt_ref: u8 = 0;
    let mut alt_val: Option<f64> = None;

    for i in 0..(count as usize).min(64) {
        let entry = ifd_off + 2 + i * 12;
        if entry + 12 > tiff.len() {
            break;
        }
        let Some(tag) = read_u16(tiff, entry, le) else {
            continue;
        };
        let Some(typ) = read_u16(tiff, entry + 2, le) else {
            continue;
        };
        let Some(cnt) = read_u32(tiff, entry + 4, le) else {
            continue;
        };
        let val_bytes = &tiff[entry + 8..entry + 12];
        match tag {
            0x0001 if typ == 2 => {
                if let Some(s) = decode_entry_value(tiff, tag, typ, cnt, val_bytes, le) {
                    lat_ref = s;
                }
            }
            0x0003 if typ == 2 => {
                if let Some(s) = decode_entry_value(tiff, tag, typ, cnt, val_bytes, le) {
                    lon_ref = s;
                }
            }
            0x0002 | 0x0004 if typ == 5 && cnt >= 3 => {
                if let Some(off) = read_u32(val_bytes, 0, le).map(|v| v as usize) {
                    if let (Some(d), Some(m), Some(s)) = (
                        read_rational_f64(tiff, off, le),
                        read_rational_f64(tiff, off + 8, le),
                        read_rational_f64(tiff, off + 16, le),
                    ) {
                        if tag == 0x0002 {
                            lat_dms = Some((d, m, s));
                        } else {
                            lon_dms = Some((d, m, s));
                        }
                    }
                }
            }
            0x0005 if typ == 1 && cnt >= 1 => {
                alt_ref = val_bytes[0];
            }
            0x0006 if typ == 5 && cnt >= 1 => {
                if let Some(off) = read_u32(val_bytes, 0, le).map(|v| v as usize) {
                    alt_val = read_rational_f64(tiff, off, le);
                }
            }
            _ => {}
        }
    }

    let mut dec_lat = None;
    let mut dec_lon = None;
    if let Some((d, m, s)) = lat_dms {
        let mut dd = d + m / 60.0 + s / 3600.0;
        if lat_ref.eq_ignore_ascii_case("S") {
            dd = -dd;
        }
        dec_lat = Some(dd);
        out.insert(
            "GPSLatitude".to_string(),
            format!("{:.6}° {}", dd.abs(), if dd < 0.0 { "S" } else { "N" }),
        );
    }
    if let Some((d, m, s)) = lon_dms {
        let mut dd = d + m / 60.0 + s / 3600.0;
        if lon_ref.eq_ignore_ascii_case("W") {
            dd = -dd;
        }
        dec_lon = Some(dd);
        out.insert(
            "GPSLongitude".to_string(),
            format!("{:.6}° {}", dd.abs(), if dd < 0.0 { "W" } else { "E" }),
        );
    }
    if let (Some(la), Some(lo)) = (dec_lat, dec_lon) {
        out.insert("GPSCoordinates".to_string(), format!("{la:.6}, {lo:.6}"));
    }
    if let Some(a) = alt_val {
        let signed = if alt_ref == 1 { -a } else { a };
        out.insert("GPSAltitude".to_string(), format!("{signed:.1} m"));
    }
}

fn parse_ifd(
    tiff: &[u8],
    ifd_off: usize,
    le: bool,
    is_exif_sub: bool,
    out: &mut BTreeMap<String, String>,
    exif_ptr: &mut Option<usize>,
    gps_ptr: &mut Option<usize>,
) {
    let Some(count) = read_u16(tiff, ifd_off, le) else {
        return;
    };
    let count = (count as usize).min(256);
    for i in 0..count {
        let entry = ifd_off + 2 + i * 12;
        if entry + 12 > tiff.len() {
            break;
        }
        let Some(tag) = read_u16(tiff, entry, le) else {
            continue;
        };
        let Some(typ) = read_u16(tiff, entry + 2, le) else {
            continue;
        };
        let Some(cnt) = read_u32(tiff, entry + 4, le) else {
            continue;
        };
        let val_bytes = &tiff[entry + 8..entry + 12];

        if !is_exif_sub && tag == 0x8769 {
            if let Some(sub_off) = read_u32(val_bytes, 0, le) {
                *exif_ptr = Some(sub_off as usize);
            }
            continue;
        }
        if !is_exif_sub && tag == 0x8825 {
            if let Some(sub_off) = read_u32(val_bytes, 0, le) {
                *gps_ptr = Some(sub_off as usize);
            }
            continue;
        }
        // XMP embedded in TIFF tag 700 (0x02BC)
        if !is_exif_sub && tag == 0x02BC {
            if let Some(off) = read_u32(val_bytes, 0, le) {
                let len = cnt as usize;
                if let Some(slice) = tiff.get(off as usize..(off as usize).saturating_add(len)) {
                    let s = String::from_utf8_lossy(slice).trim_matches('\0').to_string();
                    if !s.is_empty() {
                        out.insert("_TiffXmp".to_string(), s);
                    }
                }
            }
            continue;
        }

        let Some(name) = tag_name(tag, is_exif_sub) else {
            continue;
        };
        if let Some(val) = decode_entry_value(tiff, tag, typ, cnt, val_bytes, le) {
            if !val.is_empty() {
                out.insert(name.to_string(), val);
            }
        }
    }
}

/// Parse an EXIF / TIFF payload (with or without leading `Exif\0\0`).
pub fn parse_exif_block(data: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let tiff = if data.starts_with(b"Exif\0\0") {
        &data[6..]
    } else {
        data
    };
    if tiff.len() < 8 {
        return out;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return out,
    };
    if read_u16(tiff, 2, le) != Some(42) {
        return out;
    }
    let Some(ifd0) = read_u32(tiff, 4, le) else {
        return out;
    };
    let mut exif_sub = None;
    let mut gps_sub = None;
    parse_ifd(tiff, ifd0 as usize, le, false, &mut out, &mut exif_sub, &mut gps_sub);
    if let Some(sub_off) = exif_sub {
        let mut unused1 = None;
        let mut unused2 = None;
        parse_ifd(tiff, sub_off, le, true, &mut out, &mut unused1, &mut unused2);
    }
    if let Some(g_off) = gps_sub {
        parse_gps_ifd(tiff, g_off, le, &mut out);
    }
    out
}

/// Extract EXIF Orientation (tag 0x0112), defaults to 1.
pub fn read_tiff_orientation(data: &[u8]) -> u16 {
    let tiff = if data.starts_with(b"Exif\0\0") {
        &data[6..]
    } else {
        data
    };
    if tiff.len() < 8 {
        return 1;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return 1,
    };
    let Some(ifd) = read_u32(tiff, 4, le).map(|v| v as usize) else {
        return 1;
    };
    let Some(count) = read_u16(tiff, ifd, le) else {
        return 1;
    };
    for i in 0..(count as usize).min(256) {
        let entry = ifd + 2 + i * 12;
        if entry + 12 > tiff.len() {
            break;
        }
        if read_u16(tiff, entry, le) == Some(0x0112) {
            return read_u16(tiff, entry + 8, le).filter(|&v| (1..=8).contains(&v)).unwrap_or(1);
        }
    }
    1
}

/// Minimal 26-byte TIFF block carrying only Orientation (matches Vividia's orientationTiff).
pub fn build_orientation_tiff(orientation: u16) -> Vec<u8> {
    let o = (orientation.clamp(1, 8)) as u8;
    vec![
        0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
        0x01, 0x00, 0x00, 0x00, o, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
}
