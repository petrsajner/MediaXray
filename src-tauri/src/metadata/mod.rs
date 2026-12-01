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
use png::parse_png_bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;
use tauri::State;
use webp_gif_svg::{parse_gif_bytes, parse_psd_bytes, parse_svg_bytes, parse_webp_bytes};
use writer::{clean_media_file, edit_media_file, CleanMode, WriteResult};
use xmp::{parse_xmp_xml, EditableMetadata, ParsedXmp};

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

/// Lightweight badge + searchable prompt text returned by fast background folder scanning.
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
    pub search_text: String,
}

pub struct MetadataCacheState {
    full: Mutex<HashMap<(String, u64, u64), FullMetadata>>,
    quick: Mutex<HashMap<(String, u64, u64), QuickMetaBadge>>,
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

    // Fast format-specific binary header parsing in pure Rust
    match ext.as_str() {
        "png" => {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(p) = parse_png_bytes(&bytes) {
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
            }
        }
        "jpg" | "jpeg" => {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(j) = parse_jpeg_bytes(&bytes) {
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
        }
        "webp" => {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(w) = parse_webp_bytes(&bytes) {
                    meta.technical.width = w.width;
                    meta.technical.height = w.height;
                    meta.technical.has_alpha = w.has_alpha;
                    raw_xmp = w.xmp_xml;
                    raw_exif = w.exif_raw;
                    meta.structure_notes.extend(w.extra_chunks);
                }
            }
        }
        "gif" => {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(g) = parse_gif_bytes(&bytes) {
                    meta.technical.width = g.width;
                    meta.technical.height = g.height;
                    meta.technical.format = g.version;
                    raw_xmp = g.xmp_xml;
                    for (i, c) in g.comments.into_iter().enumerate() {
                        meta.text_chunks.insert(format!("Comment #{i}"), c);
                    }
                }
            }
        }
        "svg" => {
            if let Ok(bytes) = std::fs::read(path) {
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
        "psd" => {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(p) = parse_psd_bytes(&bytes) {
                    meta.technical.width = p.width;
                    meta.technical.height = p.height;
                    meta.technical.bit_depth = p.bit_depth.map(|b| format!("{b}-bit"));
                    meta.technical.color_space = p.color_mode;
                    raw_xmp = p.xmp_xml;
                    raw_exif = p.exif_raw;
                    meta.psd_info = p.info;
                }
            }
        }
        "tif" | "tiff" => {
            if let Ok(bytes) = std::fs::read(path) {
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
            }
        }
        "exr" => {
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
        }
        "glb" | "gltf" => {
            if let Some(g) = parse_glb_or_gltf_file(path) {
                meta.glb_summary = g.summary;
                meta.glb_json = g.json_root;
            }
        }
        "mp4" | "mov" | "m4v" => {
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
        }
        "webm" | "mkv" => {
            if matroska_has_alpha(path) {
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

    // Provenance / C2PA / Pixel Watermark scan across all collected metadata blobs
    let mut scan_slices: Vec<&[u8]> = Vec::new();
    for b in &c2pa_blobs {
        scan_slices.push(b.as_slice());
    }
    if let Some(ref x) = raw_xmp {
        scan_slices.push(x.as_bytes());
    }
    if let Some(ref ex) = raw_exif {
        scan_slices.push(ex.as_slice());
    }
    for v in meta.text_chunks.values() {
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

fn build_quick_badge(meta: &FullMetadata) -> QuickMetaBadge {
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

    // Build compact lowercase search haystack for instant prompt/metadata search in left panel!
    let mut parts: Vec<&str> = Vec::new();
    if let Some(ref s) = meta.ai.source {
        parts.push(s);
    }
    if let Some(ref s) = meta.ai.prompt {
        parts.push(s);
    }
    if let Some(ref s) = meta.ai.negative_prompt {
        parts.push(s);
    }
    if let Some(ref s) = meta.ai.model {
        parts.push(s);
    }
    for l in &meta.ai.loras {
        parts.push(l);
    }
    for p in &meta.ai.params {
        parts.push(&p.value);
    }
    if let Some(ref cap) = meta.caption_sidecar {
        parts.push(cap);
    }
    for v in meta.text_chunks.values() {
        if v.len() < 4096 {
            parts.push(v);
        }
    }
    let mut search_text = parts.join(" ").to_ascii_lowercase();
    if search_text.len() > 4096 {
        search_text.truncate(4096);
    }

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
        search_text,
    }
}

#[tauri::command]
pub async fn inspect_file(
    path: String,
    cache: State<'_, MetadataCacheState>,
) -> Result<FullMetadata, String> {
    let sig = file_sig(Path::new(&path));
    let key = (path.clone(), sig.0, sig.1);
    if let Ok(g) = cache.full.lock() {
        if let Some(hit) = g.get(&key) {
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
        g.insert(key.clone(), res.clone());
    }
    if let Ok(mut g) = cache.quick.lock() {
        g.insert(key, build_quick_badge(&res));
    }
    Ok(res)
}

/// Fast batch header scanner for thumbnails & instant prompt search across an open folder.
#[tauri::command]
pub async fn scan_badges(
    paths: Vec<String>,
    probe_videos: Option<bool>,
    cache: State<'_, MetadataCacheState>,
) -> Result<Vec<QuickMetaBadge>, String> {
    let mut out = Vec::with_capacity(paths.len());
    let mut to_scan = Vec::new();

    for p in paths {
        let sig = file_sig(Path::new(&p));
        let key = (p.clone(), sig.0, sig.1);
        if let Ok(g) = cache.quick.lock() {
            if let Some(hit) = g.get(&key) {
                out.push(hit.clone());
                continue;
            }
        }
        to_scan.push((p, key));
    }

    if !to_scan.is_empty() {
        let do_probe = probe_videos.unwrap_or(true);
        let computed: Vec<((String, u64, u64), QuickMetaBadge)> =
            tauri::async_runtime::spawn_blocking(move || {
                to_scan
                    .into_iter()
                    .filter_map(|(p, key)| {
                        let ext = ext_lower(Path::new(&p));
                        let is_vid = matches!(classify_ext(&ext), MediaKind::Video | MediaKind::Audio);
                        let meta = inspect_file_sync(&p, do_probe && is_vid).ok()?;
                        Some((key, build_quick_badge(&meta)))
                    })
                    .collect()
            })
            .await
            .map_err(|e| format!("scan_badges failed: {e}"))?;

        if let Ok(mut g) = cache.quick.lock() {
            if g.len() > 4000 {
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
                lines.join("\n")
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
