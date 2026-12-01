#[derive(Debug, Clone, Default)]
pub struct JpegExtracted {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub exif_raw: Option<Vec<u8>>,
    pub xmp_xml: Option<String>,
    pub iptc_raw: Option<Vec<u8>>,
    pub c2pa_raw: Option<Vec<u8>>,
    pub comments: Vec<String>,
    pub has_icc: bool,
    pub segments_summary: Vec<String>,
}

const JPEG_XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

pub fn parse_jpeg_bytes(bytes: &[u8]) -> Option<JpegExtracted> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut out = JpegExtracted::default();
    let mut off = 2usize;

    while off + 2 <= bytes.len() {
        if bytes[off] != 0xFF {
            off += 1;
            continue;
        }
        let mut marker = bytes[off + 1];
        while marker == 0xFF {
            off += 1;
            if off + 1 >= bytes.len() {
                return Some(out);
            }
            marker = bytes[off + 1];
        }
        // SOS or EOI: stop scanning headers
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        // Standalone markers (RST, TEM)
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            off += 2;
            continue;
        }
        if off + 4 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]) as usize;
        if len < 2 || off + 2 + len > bytes.len() {
            break;
        }
        let data = &bytes[off + 4..off + 2 + len];

        // SOF0..SOF15 (except DHT=0xC4, JPG=0xC8, DAC=0xCC)
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            if data.len() >= 5 && out.width.is_none() {
                out.height = Some(u16::from_be_bytes([data[1], data[2]]) as u32);
                out.width = Some(u16::from_be_bytes([data[3], data[4]]) as u32);
            }
        } else if marker == 0xE1 {
            // APP1: EXIF or XMP
            if data.starts_with(b"Exif\0\0") {
                out.segments_summary.push(format!("APP1 EXIF ({len} B)"));
                out.exif_raw = Some(data.to_vec());
            } else if data.starts_with(JPEG_XMP_PREFIX) {
                out.segments_summary.push(format!("APP1 XMP ({len} B)"));
                out.xmp_xml = Some(
                    String::from_utf8_lossy(&data[JPEG_XMP_PREFIX.len()..])
                        .trim_matches('\0')
                        .to_string(),
                );
            } else {
                out.segments_summary.push(format!("APP1 ({len} B)"));
            }
        } else if marker == 0xE2 {
            if data.starts_with(b"ICC_PROFILE\0") {
                out.has_icc = true;
            }
        } else if marker == 0xEB {
            // APP11: JUMBF / C2PA
            out.segments_summary
                .push(format!("APP11 JUMBF/C2PA ({len} B)"));
            let entry = out.c2pa_raw.get_or_insert_with(Vec::new);
            entry.extend_from_slice(data);
        } else if marker == 0xED {
            // APP13: Photoshop IRB / IPTC
            out.segments_summary.push(format!("APP13 IPTC/IRB ({len} B)"));
            out.iptc_raw = Some(data.to_vec());
        } else if marker == 0xFE {
            // COM comment
            let txt = String::from_utf8_lossy(data).trim_matches('\0').trim().to_string();
            if !txt.is_empty() {
                out.segments_summary.push(format!("COM ({len} B)"));
                out.comments.push(txt);
            }
        }

        off += 2 + len;
    }

    Some(out)
}
