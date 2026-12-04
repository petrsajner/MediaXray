pub mod ai_parsers;
pub mod exif;
pub mod exr_glb;
pub mod jpeg;
pub mod mp4_mkv;
pub mod png;
pub mod webp_gif_svg;
pub mod writer;
pub mod xmp;

use crate::ffmpeg::ffprobe_json;
use crate::formats::{classify_ext, ext_lower, is_webview_native_video, MediaKind};
use ai_parsers::{analyze_provenance, parse_all_ai_sources, AiSummary, ProvenanceReport};
use exif::parse_exif_block;
use exr_glb::{parse_exr_file, parse_glb_or_gltf_file};
use jpeg::parse_jpeg_bytes;
use mp4_mkv::{matroska_has_alpha, parse_mp4_file};
use png::parse_png_file;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock,
};
use std::time::UNIX_EPOCH;
use tauri::{AppHandle, Manager, State};
use webp_gif_svg::{parse_gif_bytes, parse_psd_bytes, parse_svg_bytes, parse_webp_bytes};
use writer::{clean_media_file, edit_media_file, CleanMode, WriteResult};
use xmp::{parse_xmp_xml, EditableMetadata, ParsedXmp};

static DISK_CACHE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static XMP_PROMPT_STRIP_RE: OnceLock<Regex> = OnceLock::new();

fn disk_cache_lock() -> &'static Mutex<()> {
    DISK_CACHE_LOCK.get_or_init(|| Mutex::new(()))
}

/// Strip user-authored AI prompt text from XMP before provenance/watermark keyword scanning to prevent false positives.
fn strip_xmp_prompt_for_provenance(xml: &str) -> String {
    let re = XMP_PROMPT_STRIP_RE.get_or_init(|| {
        Regex::new(r"(?is)<(?:Iptc4xmpExt|iptcExt):AIPromptInformation\b[^>]*>[\s\S]*?</(?:Iptc4xmpExt|iptcExt):AIPromptInformation\s*>")
            .expect("valid xmp prompt regex")
    });
    re.replace_all(xml, "").into_owned()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TechnicalInfo {
    pub format: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<f64>,
    pub fps: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub pixel_format: Option<String>,
    pub bit_depth: Option<String>,
    pub bitrate_kbps: Option<u64>,
    pub has_alpha: bool,
    pub color_space: Option<String>,
    pub color_chunks: Vec<String>,
    pub timecode: Option<String>,
    pub file_size: u64,
    pub modified_ms: u64,
    pub webview_playable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FullMetadata {
    pub path: String,
    pub name: String,
    pub ext: String,
    pub kind: MediaKind,
    pub technical: TechnicalInfo,
    pub ai: AiSummary,
    pub provenance: ProvenanceReport,
    pub xmp: Option<ParsedXmp>,
    pub exif: BTreeMap<String, String>,
    pub text_chunks: BTreeMap<String, String>,
    pub container_tags: BTreeMap<String, String>,
    pub exr_attributes: BTreeMap<String, String>,
    pub psd_info: BTreeMap<String, String>,
    pub glb_summary: BTreeMap<String, String>,
    pub glb_json: Option<Value>,
    pub caption_sidecar: Option<String>,
    pub structure_notes: Vec<String>,
    pub ffprobe_raw: Option<Value>,
    pub supports_lossless_clean: bool,
    pub supports_lossless_edit: bool,
}

/// Lightweight badge + searchable metadata text returned by fast viewport-prioritized scanning & disk cache.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickMetaBadge {
    pub path: String,
    pub has_ai: bool,
    pub has_any_meta: bool,
    pub badge: Option<String>,
    pub has_watermark_warning: bool,
    pub has_c2pa: bool,
    pub duration_secs: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub meta_snippet: Option<String>,
    pub search_text: String,
    #[serde(default)]
    pub probed: bool,
}

const FOLDER_CACHE_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskCachedEntry {
    size: u64,
    modified: u64,
    badge: QuickMetaBadge,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskFolderCache {
    version: u32,
    entries: HashMap<String, DiskCachedEntry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSigInput {
    pub path: String,
    pub size: u64,
    pub modified: u64,
}

fn folder_cache_file(app: &AppHandle, folder_path: &str) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("folder_meta");
    let _ = std::fs::create_dir_all(&dir);
    let norm = folder_path
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(norm.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        hex.push_str(&format!("{b:02x}"));
    }
    Some(dir.join(format!("{hex}.json")))
}

fn read_disk_folder_cache(file: &Path) -> DiskFolderCache {
    let Ok(bytes) = std::fs::read(file) else {
        return DiskFolderCache {
            version: FOLDER_CACHE_VERSION,
            entries: HashMap::new(),
        };
    };
    let parsed: DiskFolderCache = serde_json::from_slice(&bytes).unwrap_or_default();
    if parsed.version != FOLDER_CACHE_VERSION {
        return DiskFolderCache {
            version: FOLDER_CACHE_VERSION,
            entries: HashMap::new(),
        };
    }
    parsed
}

fn write_disk_folder_cache(file: &Path, cache: &DiskFolderCache) {
    if let Ok(json) = serde_json::to_vec(cache) {
        let n = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), n));
        if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, file).is_err() {
            let _ = std::fs::copy(&tmp, file);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn truncate_utf8_safe(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

type FullCacheKey = (String, u64, u64, u64, u64);
type QuickCacheKey = (String, u64, u64);

pub struct MetadataCacheState {
    full: Mutex<HashMap<FullCacheKey, FullMetadata>>,
    quick: Mutex<HashMap<QuickCacheKey, QuickMetaBadge>>,
}

impl Default for MetadataCacheState {
    fn default() -> Self {
        Self::new()
    }
}

impl MetadataCacheState {
    pub fn new() -> Self {
        Self {
            full: Mutex::new(HashMap::new()),
            quick: Mutex::new(HashMap::new()),
        }
    }

    pub fn invalidate(&self, path: &str) {
        if let Ok(mut g) = self.full.lock() {
            g.retain(|k, _| k.0 != path);
        }
        if let Ok(mut g) = self.quick.lock() {
            g.retain(|k, _| k.0 != path);
        }
    }

    pub fn clear_all(&self) {
        if let Ok(mut g) = self.full.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.quick.lock() {
            g.clear();
        }
    }
}

fn file_sig(path: &Path) -> (u64, u64) {
    let Ok(m) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let size = m.len();
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    (mtime, size)
}

fn sidecar_sig(path: &Path) -> (u64, u64) {
    let txt = path.with_extension("txt");
    if txt.is_file() {
        file_sig(&txt)
    } else {
        (0, 0)
    }
}

/// Read only PSD header + Image Resources section (skipping huge layer & pixel sections).
fn read_psd_header_and_resources(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 30];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] != b"8BPS" {
        return None;
    }
    let color_len = u32::from_be_bytes([hdr[26], hdr[27], hdr[28], hdr[29]]) as u64;
    f.seek(SeekFrom::Current(color_len as i64)).ok()?;
    let mut res_len_bytes = [0u8; 4];
    f.read_exact(&mut res_len_bytes).ok()?;
    let res_len = u32::from_be_bytes(res_len_bytes) as usize;
    let capped_res = res_len.min(16 * 1024 * 1024);
    let mut res_data = vec![0u8; capped_res];
    let n = f.read(&mut res_data).ok()?;
    res_data.truncate(n);

    // Reconstruct compact PSD prefix with color_len = 0 so `parse_psd_bytes` parses header + resources directly
    let mut out = Vec::with_capacity(34 + res_data.len());
    out.extend_from_slice(&hdr[..26]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(res_data.len() as u32).to_be_bytes());
    out.extend_from_slice(&res_data);
    Some(out)
}

/// Read only JPEG header segments up to SOS (0xFFDA), skipping compressed pixel scan data.
fn read_jpeg_headers(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut out = Vec::with_capacity(64 * 1024);
    let mut soi = [0u8; 2];
    f.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }
    out.extend_from_slice(&soi);
    const MAX_HEADER_BYTES: usize = 8 * 1024 * 1024;
    let mut b = [0u8; 1];
    while out.len() < MAX_HEADER_BYTES {
        if f.read_exact(&mut b).is_err() {
            break;
        }
        if b[0] != 0xFF {
            break;
        }
        let mut marker = 0xFFu8;
        while marker == 0xFF {
            if f.read_exact(&mut b).is_err() {
                return Some(out);
            }
            marker = b[0];
        }
        out.push(0xFF);
        out.push(marker);
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        let mut lb = [0u8; 2];
        if f.read_exact(&mut lb).is_err() {
            break;
        }
        let seg_len = u16::from_be_bytes(lb) as usize;
        if seg_len < 2 || out.len() + seg_len > MAX_HEADER_BYTES {
            break;
        }
        out.extend_from_slice(&lb);
        let mut seg = vec![0u8; seg_len - 2];
        if f.read_exact(&mut seg).is_err() {
            break;
        }
        out.extend_from_slice(&seg);
    }
    Some(out)
}

fn extract_ffprobe_info(
    val: &Value,
    tech: &mut TechnicalInfo,
    tags: &mut BTreeMap<String, String>,
) {
    if let Some(fmt) = val.get("format") {
        if let Some(d) = fmt
            .get("duration")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            tech.duration_secs = Some(d);
        }
        if let Some(br) = fmt
            .get("bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
        {
            tech.bitrate_kbps = Some(br / 1000);
        }
        if let Some(tmap) = fmt.get("tags").and_then(|v| v.as_object()) {
            for (k, v) in tmap {
                if let Some(s) = v.as_str() {
                    if k.eq_ignore_ascii_case("timecode") {
                        tech.timecode = Some(s.to_string());
                    }
                    tags.insert(k.clone(), s.to_string());
                }
            }
        }
    }

    if let Some(streams) = val.get("streams").and_then(|v| v.as_array()) {
        for s in streams {
            let ctype = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
            if ctype == "video" && tech.video_codec.is_none() {
                tech.video_codec = s
                    .get("codec_long_name")
                    .or_else(|| s.get("codec_name"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                if tech.width.is_none() {
                    tech.width = s.get("width").and_then(|v| v.as_u64()).map(|n| n as u32);
                }
                if tech.height.is_none() {
                    tech.height = s.get("height").and_then(|v| v.as_u64()).map(|n| n as u32);
                }
                tech.pixel_format = s.get("pix_fmt").and_then(|v| v.as_str()).map(String::from);
                if let Some(ref pf) = tech.pixel_format {
                    if pf.contains("rgba") || pf.contains("yuva") || pf.contains("bgra") {
                        tech.has_alpha = true;
                    }
                }
                tech.color_space = s
                    .get("color_space")
                    .or_else(|| s.get("color_primaries"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                if let Some(bpc) = s.get("bits_per_raw_sample").and_then(|v| v.as_str()) {
                    tech.bit_depth = Some(format!("{bpc}-bit"));
                }
                if let Some(rate) = s
                    .get("avg_frame_rate")
                    .or_else(|| s.get("r_frame_rate"))
                    .and_then(|v| v.as_str())
                {
                    if let Some((num, den)) = rate.split_once('/') {
                        if let (Ok(n), Ok(d)) = (num.parse::<f64>(), den.parse::<f64>()) {
                            if d > 0.0 && n > 0.0 {
                                let fps = n / d;
                                tech.fps = Some(if (fps - fps.round()).abs() < 0.01 {
                                    format!("{:.0}", fps.round())
                                } else {
                                    format!("{fps:.3}")
                                });
                            }
                        }
                    }
                }
                if let Some(stags) = s.get("tags").and_then(|v| v.as_object()) {
                    for (k, v) in stags {
                        if let Some(sv) = v.as_str() {
                            if k.eq_ignore_ascii_case("alpha_mode") && sv == "1" {
                                tech.has_alpha = true;
                            }
                            if k.eq_ignore_ascii_case("timecode") && tech.timecode.is_none() {
                                tech.timecode = Some(sv.to_string());
                            }
                            tags.entry(format!("stream:{k}")).or_insert_with(|| sv.to_string());
                        }
                    }
                }
            } else if ctype == "audio" && tech.audio_codec.is_none() {
                let name = s
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("audio");
                let sr = s
                    .get("sample_rate")
                    .and_then(|v| v.as_str())
                    .map(|r| format!(" {r} Hz"))
                    .unwrap_or_default();
                let ch = s
                    .get("channels")
                    .and_then(|v| v.as_u64())
                    .map(|c| format!(" {c}ch"))
                    .unwrap_or_default();
                tech.audio_codec = Some(format!("{name}{sr}{ch}"));
            } else if ctype == "data" {
                if let Some(tc) = s
                    .get("tags")
                    .and_then(|t| t.get("timecode"))
                    .and_then(|v| v.as_str())
                {
                    if tech.timecode.is_none() {
                        tech.timecode = Some(tc.to_string());
                    }
                }
            }
        }
    }
}

pub fn inspect_file_sync(path_str: &str, include_ffprobe: bool) -> Result<FullMetadata, String> {
    let path = Path::new(path_str);
    if !path.is_file() {
        return Err(format!("File not found: {path_str}"));
    }

    let ext = ext_lower(path);
    let kind = classify_ext(&ext);
    let (mtime, size) = file_sig(path);
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path_str.to_string());

    let mut meta = FullMetadata {
        path: path_str.to_string(),
        name,
        ext: ext.clone(),
        kind,
        technical: TechnicalInfo {
            format: ext.to_uppercase(),
            file_size: size,
            modified_ms: mtime,
            webview_playable: is_webview_native_video(&ext),
            ..Default::default()
        },
        supports_lossless_clean: matches!(
            ext.as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "svg"
                | "mp4"
                | "m4v"
                | "mov"
                | "webm"
                | "mkv"
                | "avi"
                | "mp3"
                | "wav"
                | "m4a"
                | "aac"
                | "flac"
                | "ogg"
                | "opus"
        ),
        supports_lossless_edit: matches!(
            ext.as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "svg"
                | "mp4"
                | "m4v"
                | "mov"
                | "webm"
                | "mkv"
                | "mp3"
                | "wav"
                | "m4a"
                | "flac"
                | "ogg"
                | "opus"
        ),
        ..Default::default()
    };

    // Companion .txt caption sidecar (Caption Studio / LoRA dataset workflows)
    let txt_sidecar = path.with_extension("txt");
    if txt_sidecar.is_file() {
        if let Ok(s) = std::fs::read_to_string(&txt_sidecar) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && trimmed.len() <= 256 * 1024 {
                meta.caption_sidecar = Some(trimmed.to_string());
            }
        }
    }

    let mut raw_xmp: Option<String> = None;
    let mut raw_exif: Option<Vec<u8>> = None;
    let mut c2pa_blobs: Vec<Vec<u8>> = Vec::new();
    let mut has_c2pa_box = false;

    // Fast format-specific binary header parsing in pure Rust — dispatch images by MAGIC BYTES first
    // so mismatched extensions (e.g. JPEG saved as .png) still extract full EXIF/XMP/C2PA/dimensions!
    match kind {
        MediaKind::Image => {
            // Sniff the first 16 bytes first so huge PNG/JPEG/PSD/EXR files never get read wholly into RAM!
            let mut magic = [0u8; 16];
            let n_magic = std::fs::File::open(path)
                .and_then(|mut f| f.read(&mut magic))
                .unwrap_or(0);
            let head = &magic[..n_magic];

            if ext == "exr" || (n_magic >= 4 && u32::from_le_bytes([head[0], head[1], head[2], head[3]]) == 0x0131_2F76) {
                if let Some(exr) = parse_exr_file(path) {
                    meta.technical.width = exr.width;
                    meta.technical.height = exr.height;
                    meta.technical.has_alpha = exr.channels.iter().any(|c| c.starts_with("A "));
                    meta.technical.bit_depth = Some(if exr.channels.iter().any(|c| c.contains("FLOAT")) {
                        "32-bit float".to_string()
                    } else {
                        "16-bit half".to_string()
                    });
                    if let Some(comp) = exr.compression {
                        meta.technical.video_codec = Some(format!("EXR {comp}"));
                    }
                    meta.exr_attributes = exr.attributes;
                }
            } else if n_magic >= 8 && head[..8] == png::PNG_SIG {
                if let Some(p) = parse_png_file(path) {
                    meta.technical.width = p.width;
                    meta.technical.height = p.height;
                    if let Some(bd) = p.bit_depth {
                        meta.technical.bit_depth = Some(format!("{bd}-bit"));
                    }
                    if let Some(ct) = p.color_type {
                        meta.technical.has_alpha = ct.contains("Alpha") || ct == "RGBA";
                        meta.technical.color_space = Some(ct);
                    }
                    meta.technical.color_chunks = p.color_chunks;
                    meta.text_chunks = p.text_chunks;
                    raw_xmp = p.xmp_xml;
                    raw_exif = p.exif_raw;
                    if let Some(c2) = p.c2pa_raw {
                        has_c2pa_box = true;
                        c2pa_blobs.push(c2);
                    }
                    if p.trailing_bytes > 0 {
                        meta.structure_notes
                            .push(format!("Appended trailing data after IEND: {} B", p.trailing_bytes));
                    }
                    meta.structure_notes.extend(p.chunk_summary);
                }
            } else if n_magic >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
                if let Some(jbytes) = read_jpeg_headers(path) {
                    if let Some(j) = parse_jpeg_bytes(&jbytes) {
                        meta.technical.width = j.width;
                        meta.technical.height = j.height;
                        if j.has_icc {
                            meta.technical.color_chunks.push("ICC_PROFILE".to_string());
                        }
                        raw_xmp = j.xmp_xml;
                        raw_exif = j.exif_raw;
                        if let Some(c2) = j.c2pa_raw {
                            has_c2pa_box = true;
                            c2pa_blobs.push(c2);
                        }
                        if let Some(iptc) = j.iptc_raw {
                            c2pa_blobs.push(iptc);
                        }
                        for (i, c) in j.comments.into_iter().enumerate() {
                            let k = if i == 0 {
                                "Comment".to_string()
                            } else {
                                format!("Comment #{i}")
                            };
                            meta.text_chunks.insert(k, c);
                        }
                        meta.structure_notes.extend(j.segments_summary);
                    }
                }
            } else if n_magic >= 4 && &head[0..4] == b"8BPS" {
                if let Some(pbytes) = read_psd_header_and_resources(path) {
                    if let Some(p) = parse_psd_bytes(&pbytes) {
                        meta.technical.width = p.width;
                        meta.technical.height = p.height;
                        meta.technical.bit_depth = p.bit_depth.map(|b| format!("{b}-bit"));
                        meta.technical.color_space = p.color_mode;
                        raw_xmp = p.xmp_xml;
                        raw_exif = p.exif_raw;
                        meta.psd_info = p.info;
                    }
                }
            } else if let Ok(bytes) = std::fs::read(path) {
                if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                    if let Some(w) = parse_webp_bytes(&bytes) {
                        meta.technical.width = w.width;
                        meta.technical.height = w.height;
                        meta.technical.has_alpha = w.has_alpha;
                        raw_xmp = w.xmp_xml;
                        raw_exif = w.exif_raw;
                        meta.structure_notes.extend(w.extra_chunks);
                    }
                } else if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
                    if let Some(g) = parse_gif_bytes(&bytes) {
                        meta.technical.width = g.width;
                        meta.technical.height = g.height;
                        meta.technical.format = g.version;
                        raw_xmp = g.xmp_xml;
                        for (i, c) in g.comments.into_iter().enumerate() {
                            meta.text_chunks.insert(format!("Comment #{i}"), c);
                        }
                    }
                } else if bytes.len() >= 4
                    && ((&bytes[0..4] == b"II*\0") || (&bytes[0..4] == b"MM\0*"))
                {
                    let mut ex = parse_exif_block(&bytes);
                    if let Some(txmp) = ex.remove("_TiffXmp") {
                        raw_xmp = Some(txmp);
                    }
                    if let Some(w) = ex.get("ImageWidth").and_then(|s| s.parse().ok()) {
                        meta.technical.width = Some(w);
                    }
                    if let Some(h) = ex.get("ImageLength").and_then(|s| s.parse().ok()) {
                        meta.technical.height = Some(h);
                    }
                    meta.exif = ex;
                } else if ext == "svg" || bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
                    if let Some(s) = parse_svg_bytes(&bytes) {
                        meta.technical.width = s.width;
                        meta.technical.height = s.height;
                        raw_xmp = s.xmp_xml;
                        if let Some(t) = s.title {
                            meta.text_chunks.insert("SVG Title".to_string(), t);
                        }
                        if let Some(d) = s.desc {
                            meta.text_chunks.insert("SVG Description".to_string(), d);
                        }
                    }
                }
            }

            // Fast header-only dimension fallback for BMP, TGA, ICO, or any image missing dims
            if meta.technical.width.is_none() || meta.technical.height.is_none() {
                if let Ok(reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
                    if let Ok((w, h)) = reader.into_dimensions() {
                        meta.technical.width = Some(w);
                        meta.technical.height = Some(h);
                    }
                }
            }
        }
        MediaKind::Model3d => {
            if let Some(g) = parse_glb_or_gltf_file(path) {
                meta.glb_summary = g.summary;
                meta.glb_json = g.json_root;
            }
        }
        MediaKind::Video => {
            if matches!(ext.as_str(), "mp4" | "mov" | "m4v") {
                if let Some(mp4) = parse_mp4_file(path) {
                    raw_xmp = mp4.xmp_xml;
                    if !mp4.private_uuid_boxes.is_empty() || !mp4.c2pa_raw.is_empty() {
                        has_c2pa_box = true;
                        c2pa_blobs.push(mp4.c2pa_raw);
                    }
                    if let Some(b) = mp4.major_brand {
                        meta.structure_notes.push(format!("Brand: {b}"));
                    }
                    for u in mp4.private_uuid_boxes {
                        meta.structure_notes.push(format!("Private box: {u}"));
                    }
                    meta.structure_notes.extend(mp4.box_summary);
                }
            } else if matches!(ext.as_str(), "webm" | "mkv") && matroska_has_alpha(path) {
                meta.technical.has_alpha = true;
                meta.structure_notes
                    .push("Matroska AlphaMode = 1 (transparency enabled)".to_string());
            }
        }
        _ => {}
    }

    if let Some(ref ex_bytes) = raw_exif {
        let mut ex = parse_exif_block(ex_bytes);
        if let Some(txmp) = ex.remove("_TiffXmp") {
            if raw_xmp.is_none() {
                raw_xmp = Some(txmp);
            }
        }
        meta.exif.extend(ex);
    }

    if let Some(ref xmp_str) = raw_xmp {
        meta.xmp = Some(parse_xmp_xml(xmp_str));
    }

    // Run FFprobe for video/audio (or pro images lacking dims when full inspect is requested)
    let needs_ffprobe = include_ffprobe
        && (matches!(kind, MediaKind::Video | MediaKind::Audio)
            || matches!(ext.as_str(), "dpx" | "avif" | "heic" | "heif" | "jxl"));
    if needs_ffprobe {
        if let Ok(fp) = ffprobe_json(path) {
            extract_ffprobe_info(&fp, &mut meta.technical, &mut meta.container_tags);
            // If ProRes / DNxHR / HEVC in MOV/MKV, hint webview playback capability
            if let Some(ref vc) = meta.technical.video_codec {
                let low = vc.to_ascii_lowercase();
                if low.contains("prores")
                    || low.contains("dnxhd")
                    || low.contains("dnxhr")
                    || low.contains("rawvideo")
                {
                    meta.technical.webview_playable = false;
                }
            }
            meta.ffprobe_raw = Some(fp);
        }
    }

    // Provenance / C2PA / Pixel Watermark scan across structural metadata (excluding user prompt text to avoid false positives)
    let xmp_for_prov = raw_xmp.as_deref().map(strip_xmp_prompt_for_provenance);
    let mut scan_slices: Vec<&[u8]> = Vec::new();
    for b in &c2pa_blobs {
        scan_slices.push(b.as_slice());
    }
    if let Some(ref x) = xmp_for_prov {
        scan_slices.push(x.as_bytes());
    }
    if let Some(ref ex) = raw_exif {
        scan_slices.push(ex.as_slice());
    }
    for (k, v) in &meta.text_chunks {
        if matches!(k.as_str(), "prompt" | "workflow" | "parameters" | "Description") {
            continue;
        }
        scan_slices.push(v.as_bytes());
    }
    for v in meta.container_tags.values() {
        scan_slices.push(v.as_bytes());
    }
    meta.provenance = analyze_provenance(&scan_slices, has_c2pa_box);

    // Smart AI summary extraction
    meta.ai = parse_all_ai_sources(
        meta.xmp.as_ref(),
        &meta.text_chunks,
        &meta.exif,
        &meta.container_tags,
        &meta.provenance,
    );

    // If GLB/GLTF has a generator (e.g. Hunyuan3D, Meshy, Vividia/Three.js), surface it cleanly
    if kind == MediaKind::Model3d && !meta.ai.detected {
        if let Some(gen) = meta.glb_summary.get("Generator") {
            meta.ai.source = Some(format!("3D: {gen}"));
        }
    }

    Ok(meta)
}

fn build_quick_badge(meta: &FullMetadata, probed: bool) -> QuickMetaBadge {
    let has_any_meta = meta.ai.detected
        || meta.xmp.is_some()
        || !meta.exif.is_empty()
        || !meta.text_chunks.is_empty()
        || !meta.container_tags.is_empty()
        || !meta.exr_attributes.is_empty()
        || meta.caption_sidecar.is_some()
        || meta.provenance.has_c2pa;

    let badge = if let Some(ref src) = meta.ai.source {
        Some(match src.as_str() {
            "Automatic1111 / Forge" => "A1111".to_string(),
            "Midjourney / Web AI" => "Web AI".to_string(),
            "Embedded Metadata" => "META".to_string(),
            other => other.to_string(),
        })
    } else if !meta.exr_attributes.is_empty() {
        Some("EXR".to_string())
    } else if !meta.psd_info.is_empty() {
        Some("PSD".to_string())
    } else if !meta.glb_summary.is_empty() {
        Some("3D".to_string())
    } else if meta.xmp.is_some() {
        Some("XMP".to_string())
    } else if !meta.exif.is_empty() {
        Some("EXIF".to_string())
    } else if meta.caption_sidecar.is_some() {
        Some("TXT".to_string())
    } else {
        None
    };

    // Build comprehensive lowercase search index across ALL embedded metadata (AI, XMP, EXIF, EXR, PSD, GLB, Container tags, C2PA, SynthID, captions)
    let mut parts: Vec<String> = Vec::new();
    if let Some(ref s) = meta.ai.source {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.prompt {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.negative_prompt {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.model {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.model_version {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.digital_source_type {
        parts.push(s.clone());
    }
    if let Some(ref s) = meta.ai.document_id {
        parts.push(s.clone());
    }
    for l in &meta.ai.loras {
        parts.push(l.clone());
    }
    for p in &meta.ai.params {
        parts.push(format!("{} {}", p.key, p.value));
    }
    if let Some(ref xmp) = meta.xmp {
        for (k, vals) in &xmp.properties {
            let joined = vals.join(" ");
            if joined.len() < 4096 {
                parts.push(format!("{k} {joined}"));
            }
        }
    }
    for (k, v) in &meta.exif {
        if v.len() < 2048 {
            parts.push(format!("{k} {v}"));
        }
    }
    for (k, v) in &meta.text_chunks {
        if v.len() < 4096 {
            parts.push(format!("{k} {v}"));
        }
    }
    for (k, v) in &meta.container_tags {
        if v.len() < 4096 {
            parts.push(format!("{k} {v}"));
        }
    }
    for (k, v) in &meta.exr_attributes {
        if v.len() < 1024 {
            parts.push(format!("{k} {v}"));
        }
    }
    for (k, v) in &meta.psd_info {
        parts.push(format!("{k} {v}"));
    }
    for (k, v) in &meta.glb_summary {
        parts.push(format!("{k} {v}"));
    }
    if let Some(ref cap) = meta.caption_sidecar {
        parts.push(cap.clone());
    }
    if meta.provenance.has_c2pa {
        parts.push("c2pa".to_string());
    }
    if meta.provenance.declares_pixel_watermark {
        parts.push("watermark".to_string());
    }
    for m in &meta.provenance.watermark_markers {
        parts.push(m.clone());
    }
    for m in &meta.provenance.c2pa_summary {
        parts.push(m.clone());
    }
    for m in &meta.provenance.provider_leaks {
        parts.push(m.clone());
    }

    let mut search_text = parts.join(" ").to_lowercase();
    truncate_utf8_safe(&mut search_text, 16384);

    let meta_snippet = meta
        .ai
        .prompt
        .as_deref()
        .or(meta.caption_sidecar.as_deref())
        .or(meta.ai.model.as_deref())
        .map(|s| {
            let mut sn = s.trim().replace(['\r', '\n'], " ");
            truncate_utf8_safe(&mut sn, 180);
            sn
        })
        .filter(|s| !s.is_empty());

    QuickMetaBadge {
        path: meta.path.clone(),
        has_ai: meta.ai.detected,
        has_any_meta,
        badge,
        has_watermark_warning: meta.provenance.declares_pixel_watermark,
        has_c2pa: meta.provenance.has_c2pa,
        duration_secs: meta.technical.duration_secs,
        width: meta.technical.width,
        height: meta.technical.height,
        meta_snippet,
        search_text,
        probed,
    }
}

#[tauri::command]
pub async fn inspect_file(
    path: String,
    cache: State<'_, MetadataCacheState>,
) -> Result<FullMetadata, String> {
    let p_for_sig = path.clone();
    let (sig, side_sig) = tauri::async_runtime::spawn_blocking(move || {
        let p = Path::new(&p_for_sig);
        (file_sig(p), sidecar_sig(p))
    })
    .await
    .map_err(|e| format!("inspect_file stat failed: {e}"))?;

    let full_key = (path.clone(), sig.0, sig.1, side_sig.0, side_sig.1);
    if let Ok(g) = cache.full.lock() {
        if let Some(hit) = g.get(&full_key) {
            return Ok(hit.clone());
        }
    }
    let path_clone = path.clone();
    let res = tauri::async_runtime::spawn_blocking(move || inspect_file_sync(&path_clone, true))
        .await
        .map_err(|e| format!("inspect_file task failed: {e}"))??;

    if let Ok(mut g) = cache.full.lock() {
        if g.len() > 400 {
            g.clear();
        }
        g.insert(full_key, res.clone());
    }
    if let Ok(mut g) = cache.quick.lock() {
        g.insert((path, sig.0, sig.1), build_quick_badge(&res, true));
    }
    Ok(res)
}

/// Instant disk-cache hydration for an opened folder: validates every file against `(size, modified)` and prunes removed files.
#[tauri::command]
pub async fn load_folder_cache(
    app: AppHandle,
    folder_path: String,
    files: Vec<FileSigInput>,
    cache: State<'_, MetadataCacheState>,
) -> Result<Vec<QuickMetaBadge>, String> {
    let Some(cache_file) = folder_cache_file(&app, &folder_path) else {
        return Ok(Vec::new());
    };
    let valid_hits: Vec<((String, u64, u64), QuickMetaBadge)> =
        tauri::async_runtime::spawn_blocking(move || {
            let _lock = disk_cache_lock().lock();
            let mut disk = read_disk_folder_cache(&cache_file);
            if disk.entries.is_empty() {
                return Vec::new();
            }
            let mut keep_paths = std::collections::HashSet::with_capacity(files.len());
            let mut hits = Vec::new();
            for f in files {
                keep_paths.insert(f.path.clone());
                if let Some(entry) = disk.entries.get(&f.path) {
                    if entry.size == f.size && entry.modified == f.modified {
                        hits.push(((f.path, f.modified, f.size), entry.badge.clone()));
                    }
                }
            }
            // Prune deleted files from disk cache if significant drift occurred
            let before = disk.entries.len();
            disk.entries.retain(|k, _| keep_paths.contains(k));
            if disk.entries.len() + 20 < before {
                write_disk_folder_cache(&cache_file, &disk);
            }
            hits
        })
        .await
        .map_err(|e| format!("load_folder_cache failed: {e}"))?;

    let mut out = Vec::with_capacity(valid_hits.len());
    if let Ok(mut g) = cache.quick.lock() {
        for (key, badge) in valid_hits {
            g.insert(key, badge.clone());
            out.push(badge);
        }
    }
    Ok(out)
}

/// Fast batch header scanner for viewport-prioritized thumbnails & full metadata search, persisting valid results to disk cache.
#[tauri::command]
pub async fn scan_badges(
    app: AppHandle,
    paths: Vec<String>,
    folder_path: Option<String>,
    probe_videos: Option<bool>,
    cache: State<'_, MetadataCacheState>,
) -> Result<Vec<QuickMetaBadge>, String> {
    let do_probe = probe_videos.unwrap_or(false);
    let sigged: Vec<(String, (String, u64, u64))> = tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|p| {
                let sig = file_sig(Path::new(&p));
                let key = (p.clone(), sig.0, sig.1);
                (p, key)
            })
            .collect()
    })
    .await
    .map_err(|e| format!("scan_badges stat failed: {e}"))?;

    let mut out = Vec::with_capacity(sigged.len());
    let mut to_scan = Vec::new();

    if let Ok(g) = cache.quick.lock() {
        for (p, key) in sigged {
            if let Some(hit) = g.get(&key) {
                let ext = ext_lower(Path::new(&p));
                let is_av = matches!(classify_ext(&ext), MediaKind::Video | MediaKind::Audio);
                if !do_probe || !is_av || hit.probed {
                    out.push(hit.clone());
                    continue;
                }
            }
            to_scan.push((p, key));
        }
    } else {
        to_scan = sigged;
    }

    if !to_scan.is_empty() {
        let cache_file = folder_path
            .as_deref()
            .and_then(|fp| folder_cache_file(&app, fp));

        let computed: Vec<((String, u64, u64), QuickMetaBadge)> =
            tauri::async_runtime::spawn_blocking(move || {
                let mut results = Vec::with_capacity(to_scan.len());
                for (p, key) in to_scan {
                    let ext = ext_lower(Path::new(&p));
                    let is_av = matches!(classify_ext(&ext), MediaKind::Video | MediaKind::Audio);
                    let run_probe = do_probe && is_av;
                    if let Ok(meta) = inspect_file_sync(&p, run_probe) {
                        results.push((key, build_quick_badge(&meta, run_probe || !is_av)));
                    }
                }
                // Merge into persistent per-folder disk cache under lock so parallel batches never lose entries
                if let Some(ref cf) = cache_file {
                    if !results.is_empty() {
                        let _lock = disk_cache_lock().lock();
                        let mut disk = read_disk_folder_cache(cf);
                        disk.version = FOLDER_CACHE_VERSION;
                        for ((path, modified, size), badge) in &results {
                            disk.entries.insert(
                                path.clone(),
                                DiskCachedEntry {
                                    size: *size,
                                    modified: *modified,
                                    badge: badge.clone(),
                                },
                            );
                        }
                        write_disk_folder_cache(cf, &disk);
                    }
                }
                results
            })
            .await
            .map_err(|e| format!("scan_badges failed: {e}"))?;

        if let Ok(mut g) = cache.quick.lock() {
            if g.len() > 8000 {
                g.clear();
            }
            for (key, badge) in computed {
                g.insert(key, badge.clone());
                out.push(badge);
            }
        }
    }

    Ok(out)
}

#[tauri::command]
pub async fn clean_metadata_batch(
    paths: Vec<String>,
    mode: CleanMode,
    overwrite: bool,
    cache: State<'_, MetadataCacheState>,
) -> Result<Vec<Result<WriteResult, String>>, String> {
    let paths_for_inval = paths.clone();
    let results = tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|p| {
                let existing_xmp = if mode == CleanMode::KeepXmp {
                    inspect_file_sync(&p, false)
                        .ok()
                        .and_then(|m| m.xmp.map(|x| x.raw_xml))
                } else {
                    None
                };
                clean_media_file(&p, mode, overwrite, existing_xmp.as_deref())
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| format!("clean_metadata_batch failed: {e}"))?;

    for p in paths_for_inval {
        cache.invalidate(&p);
    }
    Ok(results)
}

#[tauri::command]
pub async fn edit_file_metadata(
    path: String,
    meta: EditableMetadata,
    overwrite: bool,
    cache: State<'_, MetadataCacheState>,
) -> Result<WriteResult, String> {
    let p_clone = path.clone();
    let res = tauri::async_runtime::spawn_blocking(move || edit_media_file(&p_clone, &meta, overwrite))
        .await
        .map_err(|e| format!("edit_file_metadata failed: {e}"))??;
    cache.invalidate(&path);
    cache.invalidate(&res.output_path);
    Ok(res)
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[tauri::command]
pub async fn export_metadata(
    paths: Vec<String>,
    output_path: String,
    format: String, // "json" | "txt" | "csv"
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut records = Vec::with_capacity(paths.len());
        for p in &paths {
            if let Ok(m) = inspect_file_sync(p, true) {
                records.push(m);
            }
        }
        let content = match format.to_ascii_lowercase().as_str() {
            "json" => {
                if records.len() == 1 {
                    serde_json::to_string_pretty(&records[0])
                } else {
                    serde_json::to_string_pretty(&records)
                }
                .map_err(|e| e.to_string())?
            }
            "csv" => {
                let mut lines = vec![
                    "Name,Path,Format,Width,Height,Duration,Source,Model,Prompt,NegativePrompt,PixelWatermark,C2PA".to_string(),
                ];
                for r in &records {
                    let row = [
                        csv_escape(&r.name),
                        csv_escape(&r.path),
                        csv_escape(&r.technical.format),
                        r.technical.width.map(|v| v.to_string()).unwrap_or_default(),
                        r.technical.height.map(|v| v.to_string()).unwrap_or_default(),
                        r.technical
                            .duration_secs
                            .map(|v| format!("{v:.2}"))
                            .unwrap_or_default(),
                        csv_escape(r.ai.source.as_deref().unwrap_or("")),
                        csv_escape(r.ai.model.as_deref().unwrap_or("")),
                        csv_escape(r.ai.prompt.as_deref().unwrap_or("")),
                        csv_escape(r.ai.negative_prompt.as_deref().unwrap_or("")),
                        r.provenance.declares_pixel_watermark.to_string(),
                        r.provenance.has_c2pa.to_string(),
                    ]
                    .join(",");
                    lines.push(row);
                }
                // UTF-8 BOM so Windows Excel opens Czech/Unicode prompts cleanly
                format!("\u{FEFF}{}", lines.join("\n"))
            }
            _ => {
                // Human-readable TXT report
                let mut blocks = Vec::new();
                for r in &records {
                    let mut b = Vec::new();
                    b.push(format!("=== {} ===", r.name));
                    b.push(format!("Path: {}", r.path));
                    b.push(format!(
                        "Format: {} | {}x{} | {} bytes",
                        r.technical.format,
                        r.technical.width.unwrap_or(0),
                        r.technical.height.unwrap_or(0),
                        r.technical.file_size
                    ));
                    if let Some(ref src) = r.ai.source {
                        b.push(format!("Source: {src}"));
                    }
                    if let Some(ref m) = r.ai.model {
                        b.push(format!("Model: {m}"));
                    }
                    if let Some(ref p) = r.ai.prompt {
                        b.push(format!("\nPrompt:\n{p}"));
                    }
                    if let Some(ref np) = r.ai.negative_prompt {
                        b.push(format!("\nNegative Prompt:\n{np}"));
                    }
                    if !r.ai.params.is_empty() {
                        b.push("\nParameters:".to_string());
                        for param in &r.ai.params {
                            b.push(format!("  {}: {}", param.key, param.value));
                        }
                    }
                    if r.provenance.declares_pixel_watermark {
                        b.push(format!(
                            "\nWARNING: Pixel watermark declared ({})",
                            r.provenance.watermark_markers.join(", ")
                        ));
                    }
                    blocks.push(b.join("\n"));
                }
                blocks.join("\n\n----------------------------------------\n\n")
            }
        };

        std::fs::write(&output_path, content)
            .map_err(|e| format!("Failed to write export file: {e}"))?;
        Ok(output_path)
    })
    .await
    .map_err(|e| format!("export_metadata failed: {e}"))?
}

#[tauri::command]
pub fn save_text_file(path: String, content: String) -> Result<(), String> {
    std::fs::write(&path, content).map_err(|e| format!("Failed to write file: {e}"))
}
